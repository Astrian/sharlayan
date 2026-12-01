import { x25519 } from "@noble/curves/ed25519.js"
import {
	base64FlexibleToBytes,
	bytesToBase64Url,
	type ClientKeyPair,
	classifyCredentialChannel,
	constantTimeEqual,
	deriveV2SessionKeys,
	generateClientKeyPair,
	zeroizeBytes,
} from "./crypto.ts"
import {
	createMockPairingAndTransport,
	type MockLanOptions,
	parseMockScenarioFromSearch,
} from "./mock.ts"
import {
	createHttpTransport,
	type HttpTransportOptions,
	type LanTransport,
	parsePairingLocation,
	requirePairingLocation,
} from "./transport.ts"
import {
	type CredentialChannel,
	isFatalLanError,
	LanAuthError,
	type PairingLocation,
	toLanAuthError,
} from "./types.ts"

export interface HandshakeSummary {
	sasCode: string
	ttlSeconds: number
	isMock: boolean
}

export type AccountSubmitOutcome =
	| {
			kind: "push_sent"
			accountMasked: string
			serialNum: string
	  }
	| {
			kind: "fallback_password"
			accountMasked: string
			reason: string
	  }

export type PrimaryCredentialOutcome =
	| {
			kind: "authenticated"
			accountMasked: string
	  }
	| {
			kind: "need_secondary_otp"
			accountMasked: string
			prompt: string
	  }

export interface PushPollingCallbacks {
	onAuthenticated: (accountMasked: string) => void
	onFallbackPassword: (accountMasked: string, reason: string) => void
	onFatalError: (error: LanAuthError) => void
}

export interface LanAuthSessionInit {
	pairing: PairingLocation
	transport: LanTransport
	isMock?: boolean
}

export class LanAuthSession {
	readonly isMock: boolean

	private readonly pairing: PairingLocation
	private readonly transport: LanTransport
	private clientSecretKey: Uint8Array | null = null
	private sessionKey: Uint8Array | null = null
	private sasCodeValue = ""
	private ttlRemaining: number | null = null
	private completed = false
	private disposed = false

	private ttlTimer: ReturnType<typeof globalThis.setInterval> | null = null
	private pushTimer: ReturnType<typeof globalThis.setInterval> | null = null
	private pushInFlight = false

	private readonly ttlListeners = new Set<(remainingSeconds: number) => void>()
	private readonly fatalListeners = new Set<(error: LanAuthError) => void>()

	constructor(init: LanAuthSessionInit) {
		this.pairing = init.pairing
		this.transport = init.transport
		this.isMock = init.isMock ?? false
	}

	get sasCode(): string {
		return this.sasCodeValue
	}

	get remainingSeconds(): number | null {
		return this.ttlRemaining
	}

	onTtlChange(listener: (remainingSeconds: number) => void): () => void {
		this.ttlListeners.add(listener)
		if (this.ttlRemaining !== null) {
			listener(this.ttlRemaining)
		}
		return () => {
			this.ttlListeners.delete(listener)
		}
	}

	onFatalError(listener: (error: LanAuthError) => void): () => void {
		this.fatalListeners.add(listener)
		return () => {
			this.fatalListeners.delete(listener)
		}
	}

	async connect(): Promise<HandshakeSummary> {
		this.ensureActive()

		const expectedServerPk = base64FlexibleToBytes(
			this.pairing.serverPublicKeyB64Url,
		)
		if (expectedServerPk.length !== 32) {
			throw new LanAuthError("二维码中的安全公钥长度无效，请重新扫码", {
				code: "MISSING_PAIRING_PARAMS",
				tier: "fatal",
			})
		}

		const clientKeys = this.loadOrCreateTabKeyPair()
		this.clientSecretKey = clientKeys.secretKey

		const derived = deriveV2SessionKeys({
			mySecretKey: clientKeys.secretKey,
			peerPublicKey: expectedServerPk,
			pairToken: this.pairing.pairToken,
			clientPublicKey: clientKeys.publicKey,
			serverPublicKey: expectedServerPk,
		})

		try {
			const hs = await this.transport.handshake(clientKeys.publicKeyB64Url)
			if (!hs.ok) {
				throw new LanAuthError(hs.error || "安全握手被拒绝，请重新扫描二维码", {
					code: "PROTOCOL_ERROR",
					tier: "fatal",
				})
			}

			const reportedServerPk = base64FlexibleToBytes(hs.serverPublicKey)
			if (!constantTimeEqual(expectedServerPk, reportedServerPk)) {
				throw new LanAuthError(
					"设备公钥指纹校验不一致，连接可能存在安全风险并已中止",
					{
						code: "KEY_PIN_MISMATCH",
						tier: "fatal",
					},
				)
			}

			// Zeroize ephemeral private scalar immediately after handshake succeeds
			zeroizeBytes(this.clientSecretKey)
			this.clientSecretKey = null

			this.sessionKey = derived.sessionKey
			this.sasCodeValue = derived.sasCode
			const ttl = Math.max(1, Math.floor(hs.ttlSeconds || 180))
			this.startTtlCountdown(ttl)

			return {
				sasCode: derived.sasCode,
				ttlSeconds: ttl,
				isMock: this.isMock,
			}
		} catch (err) {
			zeroizeBytes(derived.sessionKey)
			zeroizeBytes(this.clientSecretKey)
			this.clientSecretKey = null
			throw toLanAuthError(err, "建立加密握手失败")
		}
	}

	async confirmSas(): Promise<void> {
		const key = this.requireSessionKey()
		const resp = await this.transport.sendEncryptedAction(key, {
			type: "confirm_sas",
		})
		if (resp.type === "sas_confirmed") {
			return
		}
		if (resp.type === "retry_error") {
			throw new LanAuthError(resp.message, {
				code: "RETRY_ERROR",
				tier: "recoverable",
			})
		}
		throw new LanAuthError("确认验证码时收到未知响应", {
			code: "PROTOCOL_ERROR",
			tier: "fatal",
		})
	}

	async submitAccount(rawAccount: string): Promise<AccountSubmitOutcome> {
		this.stopPushPolling()
		const account = rawAccount.trim()
		if (!account) {
			throw new LanAuthError("请输入手机号、邮箱或盛趣通行证账号", {
				code: "VALIDATION_ERROR",
				tier: "recoverable",
			})
		}

		const key = this.requireSessionKey()
		const resp = await this.transport.sendEncryptedAction(key, {
			type: "submit_account",
			account,
		})

		if (resp.type === "push_sent") {
			return {
				kind: "push_sent",
				accountMasked: resp.accountMasked,
				serialNum: resp.serialNum,
			}
		}
		if (resp.type === "fallback_password") {
			return {
				kind: "fallback_password",
				accountMasked: resp.accountMasked,
				reason: resp.reason,
			}
		}
		if (resp.type === "retry_error") {
			throw new LanAuthError(resp.message, {
				code: "RETRY_ERROR",
				tier: "recoverable",
			})
		}
		throw new LanAuthError("提交账号时收到非预期的协议响应", {
			code: "PROTOCOL_ERROR",
			tier: "fatal",
		})
	}

	startPushPolling(
		callbacks: PushPollingCallbacks,
		intervalMs = 2000,
	): () => void {
		this.stopPushPolling()

		const tick = async () => {
			if (this.pushInFlight || this.disposed || this.completed) {
				return
			}
			const key = this.sessionKey
			if (!key) {
				return
			}
			this.pushInFlight = true
			try {
				const resp = await this.transport.sendEncryptedAction(key, {
					type: "poll_push",
				})
				if (this.disposed || this.completed || !this.pushTimer) {
					return
				}

				if (resp.type === "push_pending") {
					return
				}
				if (resp.type === "authenticated") {
					this.markCompleted()
					callbacks.onAuthenticated(resp.accountMasked)
					return
				}
				if (resp.type === "fallback_password") {
					this.stopPushPolling()
					callbacks.onFallbackPassword(resp.accountMasked, resp.reason)
					return
				}
			} catch (err) {
				if (isFatalLanError(err)) {
					const fatal = toLanAuthError(err)
					this.dispose()
					callbacks.onFatalError(fatal)
				}
				// Transient polling blips are ignored until next tick or TTL timeout
			} finally {
				this.pushInFlight = false
			}
		}

		this.pushTimer = globalThis.setInterval(() => {
			void tick()
		}, intervalMs)

		return () => this.stopPushPolling()
	}

	stopPushPolling(): void {
		if (this.pushTimer !== null) {
			globalThis.clearInterval(this.pushTimer)
			this.pushTimer = null
		}
	}

	async cancelPush(): Promise<{ accountMasked: string; reason: string }> {
		this.stopPushPolling()
		const key = this.requireSessionKey()
		const resp = await this.transport.sendEncryptedAction(key, {
			type: "cancel_push",
		})
		if (resp.type === "fallback_password") {
			return {
				accountMasked: resp.accountMasked,
				reason: resp.reason,
			}
		}
		return {
			accountMasked: "",
			reason: "已切换至动态密码或静态密码登录",
		}
	}

	async submitPrimaryCredential(
		rawSecret: string,
		explicitChannel: Exclude<CredentialChannel, "secondary_otp"> = "auto",
	): Promise<PrimaryCredentialOutcome> {
		this.stopPushPolling()
		if (!rawSecret.trim()) {
			throw new LanAuthError("请输入动态密码或静态密码", {
				code: "VALIDATION_ERROR",
				tier: "recoverable",
			})
		}

		const channel =
			explicitChannel === "auto"
				? classifyCredentialChannel(rawSecret)
				: explicitChannel
		const secret = channel === "daoyu_otp" ? rawSecret.trim() : rawSecret

		const key = this.requireSessionKey()
		const resp = await this.transport.sendEncryptedAction(key, {
			type: "submit_credential",
			channel,
			secret,
		})

		if (resp.type === "authenticated") {
			this.markCompleted()
			return {
				kind: "authenticated",
				accountMasked: resp.accountMasked,
			}
		}
		if (resp.type === "need_secondary_otp") {
			return {
				kind: "need_secondary_otp",
				accountMasked: resp.accountMasked,
				prompt: resp.prompt,
			}
		}
		if (resp.type === "retry_error") {
			throw new LanAuthError(resp.message, {
				code: "RETRY_ERROR",
				tier: "recoverable",
			})
		}
		throw new LanAuthError("提交密码凭据时收到未知响应", {
			code: "PROTOCOL_ERROR",
			tier: "fatal",
		})
	}

	async submitSecondaryOtp(rawOtp: string): Promise<{ accountMasked: string }> {
		const compact = rawOtp.replace(/\s+/g, "")
		if (!/^[A-Za-z0-9]{6}$/.test(compact)) {
			throw new LanAuthError(
				"请输入「叨鱼」App 显示的 6 位字母或数字动态密码",
				{
					code: "VALIDATION_ERROR",
					tier: "recoverable",
				},
			)
		}

		const key = this.requireSessionKey()
		const resp = await this.transport.sendEncryptedAction(key, {
			type: "submit_credential",
			channel: "secondary_otp",
			secret: compact,
		})

		if (resp.type === "authenticated") {
			this.markCompleted()
			return { accountMasked: resp.accountMasked }
		}
		if (resp.type === "retry_error") {
			throw new LanAuthError(resp.message, {
				code: "RETRY_ERROR",
				tier: "recoverable",
			})
		}
		throw new LanAuthError("二次安全验证时收到未知响应", {
			code: "PROTOCOL_ERROR",
			tier: "fatal",
		})
	}

	dispose(): void {
		this.disposed = true
		this.stopPushPolling()
		this.stopTtlCountdown()
		zeroizeBytes(this.clientSecretKey)
		zeroizeBytes(this.sessionKey)
		this.clientSecretKey = null
		this.sessionKey = null
	}

	private markCompleted(): void {
		this.completed = true
		this.stopPushPolling()
		this.stopTtlCountdown()
		this.clearTabKeyPair()
		zeroizeBytes(this.sessionKey)
		this.sessionKey = null
	}

	private loadOrCreateTabKeyPair(): ClientKeyPair {
		const storageKey = `sharlayan_ephem_sk_${this.pairing.pairToken}`
		try {
			const cached = globalThis.sessionStorage?.getItem(storageKey)
			if (cached) {
				const secretKey = base64FlexibleToBytes(cached)
				if (secretKey.length === 32) {
					const publicKey = x25519.getPublicKey(secretKey)
					return {
						secretKey,
						publicKey,
						publicKeyB64Url: bytesToBase64Url(publicKey),
					}
				}
			}
		} catch {
			// Ignore storage unavailability
		}

		const fresh = generateClientKeyPair()
		try {
			globalThis.sessionStorage?.setItem(
				storageKey,
				bytesToBase64Url(fresh.secretKey),
			)
		} catch {
			// Ignore storage unavailability
		}
		return fresh
	}

	private clearTabKeyPair(): void {
		try {
			globalThis.sessionStorage?.removeItem(
				`sharlayan_ephem_sk_${this.pairing.pairToken}`,
			)
		} catch {
			// Ignore storage unavailability
		}
	}

	private startTtlCountdown(initialSeconds: number): void {
		this.stopTtlCountdown()
		this.ttlRemaining = initialSeconds
		for (const listener of this.ttlListeners) {
			listener(initialSeconds)
		}

		this.ttlTimer = globalThis.setInterval(() => {
			if (this.completed || this.disposed || this.ttlRemaining === null) {
				this.stopTtlCountdown()
				return
			}
			const next = Math.max(0, this.ttlRemaining - 1)
			this.ttlRemaining = next
			for (const listener of this.ttlListeners) {
				listener(next)
			}

			if (next <= 0) {
				const timeoutErr = new LanAuthError(
					"本次扫码登录已超过有效时间，请回到另一台设备上重新打开二维码",
					{
						code: "SESSION_TIMEOUT",
						tier: "fatal",
					},
				)
				this.dispose()
				for (const listener of this.fatalListeners) {
					listener(timeoutErr)
				}
			}
		}, 1000)
	}

	private stopTtlCountdown(): void {
		if (this.ttlTimer !== null) {
			globalThis.clearInterval(this.ttlTimer)
			this.ttlTimer = null
		}
	}

	private requireSessionKey(): Uint8Array {
		this.ensureActive()
		if (!this.sessionKey) {
			throw new LanAuthError("加密会话尚未就绪或已结束，请重新扫码", {
				code: "SESSION_EXPIRED",
				tier: "fatal",
			})
		}
		return this.sessionKey
	}

	private ensureActive(): void {
		if (this.completed) {
			throw new LanAuthError("当前登录流程已完成，无需重复提交", {
				code: "SESSION_EXPIRED",
				tier: "fatal",
			})
		}
		if (this.disposed) {
			throw new LanAuthError("当前安全连接已关闭，请重新扫描掌机二维码", {
				code: "SESSION_EXPIRED",
				tier: "fatal",
			})
		}
	}
}

export interface AutoSessionOptions extends HttpTransportOptions {
	location?: Location | URL | string
	allowDevMock?: boolean
	mockOptions?: MockLanOptions
}

export function createLanSession(
	pairing: PairingLocation,
	options?: HttpTransportOptions,
): LanAuthSession {
	return new LanAuthSession({
		pairing,
		transport: createHttpTransport(pairing, options),
		isMock: false,
	})
}

export function createMockLanSession(options?: MockLanOptions): LanAuthSession {
	const { pairing, transport } = createMockPairingAndTransport(options)
	return new LanAuthSession({
		pairing,
		transport,
		isMock: true,
	})
}

/**
 * Resolves a real HTTP session when `/pair/<token>#spk=<pubkey>` is present in the URL,
 * or falls back to an in-memory encrypted mock session ONLY when `allowDevMock` is enabled
 * (e.g. `import.meta.env.DEV`).
 */
export function createAutoLanSession(
	options: AutoSessionOptions = {},
): LanAuthSession {
	const loc = options.location ?? globalThis.location
	const parsed = parsePairingLocation(loc)
	if (parsed) {
		return createLanSession(parsed, options)
	}

	if (options.allowDevMock) {
		const search =
			typeof loc === "string"
				? new URL(loc, "http://localhost").search
				: loc instanceof URL
					? loc.search
					: loc.search
		const scenario =
			options.mockOptions?.scenario ?? parseMockScenarioFromSearch(search)
		return createMockLanSession({
			...options.mockOptions,
			scenario,
		})
	}

	// Throws a typed fatal MISSING_PAIRING_PARAMS error for production builds without QR params
	const strict = requirePairingLocation(loc)
	return createLanSession(strict, options)
}
