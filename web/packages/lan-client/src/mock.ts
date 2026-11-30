import {
	base64FlexibleToBytes,
	classifyCredentialChannel,
	decryptV2Frame,
	deriveV2SessionKeys,
	encryptV2Frame,
	generateClientKeyPair,
} from "./crypto.ts"
import type { LanTransport } from "./transport.ts"
import {
	LanAuthError,
	type LanClientAction,
	type LanHandshakeResponse,
	type LanMetaResponse,
	type LanServerResponse,
	type PairingLocation,
} from "./types.ts"

export type MockScenario =
	| "default"
	| "push-ok"
	| "push-wait"
	| "push-fallback"
	| "nopush"
	| "2fa"
	| "locked"
	| "expired"

export interface MockLanOptions {
	scenario?: MockScenario
	latencyMs?: number
	ttlSeconds?: number
}

const VALID_SCENARIOS = new Set<MockScenario>([
	"default",
	"push-ok",
	"push-wait",
	"push-fallback",
	"nopush",
	"2fa",
	"locked",
	"expired",
])

export function parseMockScenarioFromSearch(search = ""): MockScenario {
	const raw = new URLSearchParams(search.replace(/^\?/, ""))
		.get("mock")
		?.trim() as MockScenario | undefined
	if (raw && VALID_SCENARIOS.has(raw)) {
		return raw
	}
	return "default"
}

function maskAccount(account: string): string {
	const trimmed = account.trim()
	if (trimmed.length <= 4) {
		return `${trimmed.slice(0, 1)}***`
	}
	return `${trimmed.slice(0, 2)}***${trimmed.slice(-2)}`
}

function delay(ms: number): Promise<void> {
	if (ms <= 0) return Promise.resolve()
	return new Promise((resolve) => globalThis.setTimeout(resolve, ms))
}

export function createMockPairingAndTransport(options: MockLanOptions = {}): {
	pairing: PairingLocation
	transport: LanTransport
} {
	const scenario = options.scenario ?? "default"
	const latencyMs = options.latencyMs ?? 280
	const initialTtl = options.ttlSeconds ?? 180

	const serverKeys = generateClientKeyPair()
	const pairToken = "mock0123456789abcdef0123456789ab"
	const pairing: PairingLocation = {
		baseUrl: "http://mock.sharlayan.local",
		pairToken,
		serverPublicKeyB64Url: serverKeys.publicKeyB64Url,
	}

	let serverSessionKey: Uint8Array | null = null
	let sasConfirmed = false
	let currentAccount = ""
	let pushPollCount = 0
	let pendingSecondary = false

	const transport: LanTransport = {
		async fetchMeta(): Promise<LanMetaResponse> {
			await delay(latencyMs)
			if (scenario === "expired") {
				throw new LanAuthError(
					"当前登录会话已过期或已完成，请在掌机上重新打开二维码",
					{
						code: "SESSION_EXPIRED",
						tier: "fatal",
						httpStatus: 403,
					},
				)
			}
			return {
				ok: true,
				protocol: "v2",
				ttlSeconds: initialTtl,
				serverPublicKey: serverKeys.publicKeyB64Url,
			}
		},

		async handshake(
			clientPublicKeyB64Url: string,
		): Promise<LanHandshakeResponse> {
			await delay(latencyMs)
			if (scenario === "locked") {
				throw new LanAuthError(
					"当前登录二维码已被另一台设备绑定，请回到掌机重新打开二维码",
					{
						code: "SESSION_LOCKED",
						tier: "fatal",
						httpStatus: 409,
					},
				)
			}
			if (scenario === "expired") {
				throw new LanAuthError(
					"当前登录会话已过期或已完成，请在掌机上重新打开二维码",
					{
						code: "SESSION_EXPIRED",
						tier: "fatal",
						httpStatus: 403,
					},
				)
			}

			const clientPk = base64FlexibleToBytes(clientPublicKeyB64Url)
			const derived = deriveV2SessionKeys({
				mySecretKey: serverKeys.secretKey,
				peerPublicKey: clientPk,
				pairToken,
				clientPublicKey: clientPk,
				serverPublicKey: serverKeys.publicKey,
			})
			serverSessionKey = derived.sessionKey

			return {
				ok: true,
				serverPublicKey: serverKeys.publicKeyB64Url,
				ttlSeconds: initialTtl,
			}
		},

		async sendEncryptedAction(
			clientSessionKey: Uint8Array,
			action: LanClientAction,
		): Promise<LanServerResponse> {
			await delay(latencyMs)
			if (!serverSessionKey) {
				throw new LanAuthError("尚未建立安全握手", {
					code: "PROTOCOL_ERROR",
					tier: "fatal",
					httpStatus: 403,
				})
			}

			// Exercise full ChaCha20-Poly1305 AEAD wire framing in mock mode as well
			const wireReq = encryptV2Frame(clientSessionKey, action)
			const decodedAction = decryptV2Frame<LanClientAction>(
				serverSessionKey,
				wireReq,
			)

			if (decodedAction.type !== "confirm_sas" && !sasConfirmed) {
				throw new LanAuthError("请先核对并确认设备验证码", {
					code: "PROTOCOL_ERROR",
					tier: "fatal",
					httpStatus: 403,
				})
			}

			let reply: LanServerResponse
			switch (decodedAction.type) {
				case "confirm_sas": {
					sasConfirmed = true
					reply = { type: "sas_confirmed" }
					break
				}
				case "submit_account": {
					currentAccount = decodedAction.account.trim()
					pendingSecondary = false
					pushPollCount = 0
					if (!currentAccount) {
						reply = {
							type: "retry_error",
							message: "请输入盛趣通行证、手机号或邮箱",
						}
					} else if (
						scenario === "nopush" ||
						currentAccount.toLowerCase().includes("nopush")
					) {
						reply = {
							type: "fallback_password",
							accountMasked: maskAccount(currentAccount),
							reason: "当前账号未启用叨鱼一键登录，请输入动态密码或静态密码",
						}
					} else {
						reply = {
							type: "push_sent",
							accountMasked: maskAccount(currentAccount),
							serialNum: "58429",
						}
					}
					break
				}
				case "poll_push": {
					pushPollCount += 1
					if (scenario === "push-fallback" && pushPollCount >= 2) {
						reply = {
							type: "fallback_password",
							accountMasked: maskAccount(currentAccount),
							reason: "叨鱼一键登录请求已超时或被拒绝，请改用密码登录",
						}
					} else if (
						(scenario === "default" || scenario === "push-ok") &&
						pushPollCount >= 3
					) {
						reply = {
							type: "authenticated",
							accountMasked: maskAccount(currentAccount),
						}
					} else {
						reply = { type: "push_pending" }
					}
					break
				}
				case "cancel_push": {
					reply = {
						type: "fallback_password",
						accountMasked: maskAccount(currentAccount),
						reason: "已切换至动态密码或静态密码登录",
					}
					break
				}
				case "submit_credential": {
					const secret = decodedAction.secret.trim()
					const ch =
						decodedAction.channel === "auto" || !decodedAction.channel
							? pendingSecondary
								? "secondary_otp"
								: classifyCredentialChannel(secret)
							: decodedAction.channel

					if (ch === "secondary_otp") {
						if (secret.toLowerCase() === "wrong" || secret === "000000") {
							reply = {
								type: "retry_error",
								message: "动态密码错误或已过期，请重新输入",
							}
						} else {
							pendingSecondary = false
							reply = {
								type: "authenticated",
								accountMasked: maskAccount(currentAccount),
							}
						}
					} else if (secret === "wrong") {
						reply = {
							type: "retry_error",
							message: "账号或密码不正确，请检查后重试",
						}
					} else if (
						ch === "password" &&
						(scenario === "2fa" ||
							secret === "2fa" ||
							secret === "need2fa" ||
							currentAccount.toLowerCase().includes("2fa"))
					) {
						pendingSecondary = true
						reply = {
							type: "need_secondary_otp",
							accountMasked: maskAccount(currentAccount),
							prompt:
								"检测到异地或新设备登录保护，请输入「叨鱼」App 内的 6 位动态密码。",
						}
					} else {
						reply = {
							type: "authenticated",
							accountMasked: maskAccount(currentAccount),
						}
					}
					break
				}
			}

			const wireResp = encryptV2Frame(serverSessionKey, reply)
			return decryptV2Frame<LanServerResponse>(clientSessionKey, wireResp)
		},
	}

	return { pairing, transport }
}
