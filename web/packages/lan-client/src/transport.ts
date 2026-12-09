import { decryptV2Frame, encryptV2Frame } from "./crypto.ts"
import {
	LanAuthError,
	type LanClientAction,
	type LanHandshakeResponse,
	type LanMetaResponse,
	type LanServerResponse,
	type PairingLocation,
	type V2CipherFrame,
} from "./types.ts"

export interface LanTransport {
	fetchMeta(): Promise<LanMetaResponse>
	handshake(clientPublicKeyB64Url: string): Promise<LanHandshakeResponse>
	sendEncryptedAction(
		sessionKey: Uint8Array,
		action: LanClientAction,
	): Promise<LanServerResponse>
}

export interface HttpTransportOptions {
	fetchImpl?: typeof fetch
	requestTimeoutMs?: number
}

const PAIR_PATH_RE = /^\/pair\/([^/?#]+)(?:\/|$)/

export function parsePairingLocation(
	input: Location | URL | string = globalThis.location,
): PairingLocation | null {
	let url: URL
	try {
		if (typeof input === "string") {
			url = new URL(input, "http://localhost")
		} else if (input instanceof URL) {
			url = input
		} else {
			url = new URL(input.href)
		}
	} catch {
		return null
	}

	const match = PAIR_PATH_RE.exec(url.pathname)
	const pairToken = match?.[1]?.trim() ?? ""
	const rawHash = url.hash.replace(/^#/, "")
	const hashParams = new URLSearchParams(rawHash)
	const spk = hashParams.get("spk")?.trim() ?? ""
	const bh = hashParams.get("bh")?.trim() ?? ""

	if (!pairToken || !spk) {
		return null
	}

	return {
		baseUrl: url.origin,
		pairToken,
		serverPublicKeyB64Url: spk,
		...(bh ? { bundleHash: bh } : {}),
	}
}

export function requirePairingLocation(
	input: Location | URL | string = globalThis.location,
): PairingLocation {
	let url: URL
	try {
		url =
			typeof input === "string"
				? new URL(input, "http://localhost")
				: input instanceof URL
					? input
					: new URL(input.href)
	} catch (cause) {
		throw new LanAuthError("无效的配对页面地址，请重新扫描掌机二维码", {
			code: "MISSING_PAIRING_PARAMS",
			tier: "fatal",
			cause,
		})
	}

	const match = PAIR_PATH_RE.exec(url.pathname)
	const pairToken = match?.[1]?.trim() ?? ""
	if (!pairToken) {
		throw new LanAuthError(
			"缺少一次性配对凭证，请使用手机重新扫描掌机上的二维码",
			{
				code: "MISSING_PAIRING_PARAMS",
				tier: "fatal",
			},
		)
	}

	const hashParams = new URLSearchParams(url.hash.replace(/^#/, ""))
	const spk = hashParams.get("spk")?.trim() ?? ""
	const bh = hashParams.get("bh")?.trim() ?? ""
	if (!spk) {
		throw new LanAuthError(
			"缺少设备安全公钥参数（#spk），请重新扫描掌机上的完整二维码",
			{
				code: "MISSING_PAIRING_PARAMS",
				tier: "fatal",
			},
		)
	}

	return {
		baseUrl: url.origin,
		pairToken,
		serverPublicKeyB64Url: spk,
		...(bh ? { bundleHash: bh } : {}),
	}
}

async function fetchWithTimeout(
	fetchFn: typeof fetch,
	url: string,
	init: RequestInit,
	timeoutMs: number,
): Promise<Response> {
	const controller = new AbortController()
	const timer = globalThis.setTimeout(() => controller.abort(), timeoutMs)
	try {
		return await fetchFn(url, { ...init, signal: controller.signal })
	} finally {
		globalThis.clearTimeout(timer)
	}
}

function mapHttpFailure(status: number, serverErrorMsg?: string): LanAuthError {
	if (status === 409) {
		return new LanAuthError(
			"当前登录二维码已被另一台设备绑定，请回到掌机重新打开二维码",
			{
				code: "SESSION_LOCKED",
				tier: "fatal",
				httpStatus: status,
			},
		)
	}
	if (status === 403 || status === 410) {
		return new LanAuthError(
			"当前登录会话已过期或已完成，请在掌机上重新打开二维码",
			{
				code: "SESSION_EXPIRED",
				tier: "fatal",
				httpStatus: status,
			},
		)
	}
	if (status === 400) {
		return new LanAuthError(
			serverErrorMsg || "加密通道校验失败，请回到掌机重新扫描二维码",
			{
				code: "CRYPTO_FAILURE",
				tier: "fatal",
				httpStatus: status,
			},
		)
	}
	if (status === 408 || status >= 500) {
		return new LanAuthError("掌机处理请求超时或繁忙，请稍后重试", {
			code: "NETWORK_TRANSIENT",
			tier: "recoverable",
			httpStatus: status,
		})
	}
	return new LanAuthError(serverErrorMsg || `请求异常（HTTP ${status}）`, {
		code: "PROTOCOL_ERROR",
		tier: "fatal",
		httpStatus: status,
	})
}

async function readErrorField(resp: Response): Promise<string | undefined> {
	try {
		const data = (await resp.json()) as { error?: unknown }
		return typeof data.error === "string" ? data.error : undefined
	} catch {
		return undefined
	}
}

export function createHttpTransport(
	pairing: PairingLocation,
	options: HttpTransportOptions = {},
): LanTransport {
	const fetchFn = options.fetchImpl ?? globalThis.fetch.bind(globalThis)
	const timeoutMs = options.requestTimeoutMs ?? 15_000
	const prefix = `${pairing.baseUrl}/pair/${encodeURIComponent(pairing.pairToken)}`

	const probeHostAlive = async (): Promise<boolean> => {
		try {
			const resp = await fetchWithTimeout(
				fetchFn,
				`${prefix}/api/meta`,
				{ method: "GET", cache: "no-store" },
				1500,
			)
			return resp.ok
		} catch {
			return false
		}
	}

	return {
		async fetchMeta(): Promise<LanMetaResponse> {
			let resp: Response
			try {
				resp = await fetchWithTimeout(
					fetchFn,
					`${prefix}/api/meta`,
					{ method: "GET", cache: "no-store" },
					timeoutMs,
				)
			} catch (cause) {
				throw new LanAuthError(
					"无法连接到另一台设备，请确认两台设备处于同一局域网且登录窗口仍处于打开状态",
					{
						code: "SESSION_EXPIRED",
						tier: "fatal",
						cause,
					},
				)
			}

			if (!resp.ok) {
				throw mapHttpFailure(resp.status, await readErrorField(resp))
			}
			return (await resp.json()) as LanMetaResponse
		},

		async handshake(
			clientPublicKeyB64Url: string,
		): Promise<LanHandshakeResponse> {
			let resp: Response
			try {
				resp = await fetchWithTimeout(
					fetchFn,
					`${prefix}/api/handshake`,
					{
						method: "POST",
						headers: { "Content-Type": "application/json" },
						cache: "no-store",
						body: JSON.stringify({ clientPublicKey: clientPublicKeyB64Url }),
					},
					timeoutMs,
				)
			} catch (cause) {
				throw new LanAuthError(
					"无法与另一台设备建立安全握手，请确认设备处于同一 Wi-Fi 且二维码未超时关闭",
					{
						code: "SESSION_EXPIRED",
						tier: "fatal",
						cause,
					},
				)
			}

			if (!resp.ok) {
				throw mapHttpFailure(resp.status, await readErrorField(resp))
			}
			return (await resp.json()) as LanHandshakeResponse
		},

		async sendEncryptedAction(
			sessionKey: Uint8Array,
			action: LanClientAction,
		): Promise<LanServerResponse> {
			const reqFrame = encryptV2Frame(sessionKey, action)

			let resp: Response
			try {
				resp = await fetchWithTimeout(
					fetchFn,
					`${prefix}/api/action`,
					{
						method: "POST",
						headers: { "Content-Type": "application/json" },
						cache: "no-store",
						body: JSON.stringify(reqFrame),
					},
					timeoutMs,
				)
			} catch (cause) {
				if (cause instanceof DOMException && cause.name === "AbortError") {
					throw new LanAuthError("请求响应超时，请检查局域网连接后重试", {
						code: "NETWORK_TRANSIENT",
						tier: "recoverable",
						cause,
					})
				}
				const stillAlive = await probeHostAlive()
				if (!stillAlive) {
					throw new LanAuthError(
						"与另一台设备的连接已断开（登录窗口可能已关闭或超时），请重新扫码",
						{
							code: "SESSION_EXPIRED",
							tier: "fatal",
							cause,
						},
					)
				}
				throw new LanAuthError("局域网传输暂时中断，请重试一次", {
					code: "NETWORK_TRANSIENT",
					tier: "recoverable",
					cause,
				})
			}

			if (!resp.ok) {
				throw mapHttpFailure(resp.status, await readErrorField(resp))
			}

			let respFrame: V2CipherFrame
			try {
				respFrame = (await resp.json()) as V2CipherFrame
			} catch (cause) {
				throw new LanAuthError("主机返回了无效的响应格式", {
					code: "PROTOCOL_ERROR",
					tier: "fatal",
					cause,
				})
			}

			return decryptV2Frame<LanServerResponse>(sessionKey, respFrame)
		},
	}
}
