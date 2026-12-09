export type CredentialChannel = "auto" | "daoyu_otp" | "password"

export type LanClientAction =
	| { type: "confirm_sas" }
	| { type: "submit_account"; account: string }
	| { type: "poll_push" }
	| { type: "cancel_push" }
	| {
			type: "submit_credential"
			channel?: CredentialChannel
			secret: string
	  }

export type LanServerResponse =
	| { type: "sas_confirmed" }
	| { type: "push_sent"; accountMasked: string; serialNum: string }
	| { type: "push_pending" }
	| { type: "fallback_password"; accountMasked: string; reason: string }
	| { type: "need_secondary_otp"; accountMasked: string; prompt: string }
	| { type: "retry_error"; message: string }
	| { type: "authenticated"; accountMasked: string }

export interface V2CipherFrame {
	nonce: string
	ciphertext: string
}

export interface LanMetaResponse {
	ok: boolean
	protocol: string
	ttlSeconds: number
	serverPublicKey: string
	bundleHash?: string
}

export interface LanHandshakeResponse {
	ok: boolean
	serverPublicKey: string
	ttlSeconds: number
	bundleHash?: string
	error?: string
}

export interface PairingLocation {
	baseUrl: string
	pairToken: string
	serverPublicKeyB64Url: string
	bundleHash?: string
}

export type LanErrorTier = "recoverable" | "fatal"

export type LanErrorCode =
	| "VALIDATION_ERROR"
	| "RETRY_ERROR"
	| "NETWORK_TRANSIENT"
	| "MISSING_PAIRING_PARAMS"
	| "KEY_PIN_MISMATCH"
	| "BUNDLE_HASH_MISMATCH"
	| "SESSION_LOCKED"
	| "SESSION_EXPIRED"
	| "SESSION_TIMEOUT"
	| "CRYPTO_FAILURE"
	| "PROTOCOL_ERROR"

export interface LanAuthErrorOptions {
	code: LanErrorCode
	tier: LanErrorTier
	httpStatus?: number
	cause?: unknown
}

export class LanAuthError extends Error {
	readonly code: LanErrorCode
	readonly tier: LanErrorTier
	readonly httpStatus?: number

	constructor(message: string, options: LanAuthErrorOptions) {
		super(
			message,
			options.cause !== undefined ? { cause: options.cause } : undefined,
		)
		this.name = "LanAuthError"
		this.code = options.code
		this.tier = options.tier
		this.httpStatus = options.httpStatus
	}

	get canRetry(): boolean {
		return this.tier === "recoverable"
	}
}

export function isLanAuthError(err: unknown): err is LanAuthError {
	return err instanceof LanAuthError
}

export function isFatalLanError(err: unknown): boolean {
	return isLanAuthError(err) && err.tier === "fatal"
}

export function toLanAuthError(
	err: unknown,
	fallbackMessage = "发生了未知错误，请稍后重试",
): LanAuthError {
	if (isLanAuthError(err)) {
		return err
	}
	if (err instanceof Error) {
		return new LanAuthError(err.message || fallbackMessage, {
			code: "NETWORK_TRANSIENT",
			tier: "recoverable",
			cause: err,
		})
	}
	return new LanAuthError(fallbackMessage, {
		code: "PROTOCOL_ERROR",
		tier: "recoverable",
		cause: err,
	})
}
