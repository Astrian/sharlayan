import { chacha20poly1305 } from "@noble/ciphers/chacha.js"
import { x25519 } from "@noble/curves/ed25519.js"
import { hkdf } from "@noble/hashes/hkdf.js"
import { sha256 } from "@noble/hashes/sha2.js"
import {
	type CredentialChannel,
	LanAuthError,
	type LanServerResponse,
	type V2CipherFrame,
} from "./types.ts"

const HKDF_PREFIX_V2_ENC = new TextEncoder().encode("sharlayan-lan-v2-enc")
const HKDF_PREFIX_V2_SAS = new TextEncoder().encode("sharlayan-lan-v2-sas")
const B64_ALPHABET =
	"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/"

export function zeroizeBytes(buf: Uint8Array | null | undefined): void {
	if (buf) {
		buf.fill(0)
	}
}

export function constantTimeEqual(a: Uint8Array, b: Uint8Array): boolean {
	if (a.length !== b.length) {
		return false
	}
	let diff = 0
	for (let i = 0; i < a.length; i++) {
		diff |= (a[i] ?? 0) ^ (b[i] ?? 0)
	}
	return diff === 0
}

export function bytesToBase64Url(bytes: Uint8Array): string {
	let out = ""
	const len = bytes.length
	for (let i = 0; i < len; i += 3) {
		const b0 = bytes[i] ?? 0
		const b1 = i + 1 < len ? (bytes[i + 1] ?? 0) : 0
		const b2 = i + 2 < len ? (bytes[i + 2] ?? 0) : 0
		const triplet = (b0 << 16) | (b1 << 8) | b2
		out += B64_ALPHABET[(triplet >>> 18) & 63]
		out += B64_ALPHABET[(triplet >>> 12) & 63]
		if (i + 1 < len) {
			out += B64_ALPHABET[(triplet >>> 6) & 63]
		}
		if (i + 2 < len) {
			out += B64_ALPHABET[triplet & 63]
		}
	}
	return out.replace(/\+/g, "-").replace(/\//g, "_")
}

export function base64FlexibleToBytes(input: string): Uint8Array {
	const trimmed = input
		.trim()
		.replace(/-/g, "+")
		.replace(/_/g, "/")
		.replace(/=+$/, "")
	if (trimmed.length % 4 === 1) {
		throw new LanAuthError("无效的 Base64 编码长度", {
			code: "CRYPTO_FAILURE",
			tier: "fatal",
		})
	}
	const outLen = Math.floor((trimmed.length * 3) / 4)
	const out = new Uint8Array(outLen)
	let outIdx = 0
	let acc = 0
	let bits = 0

	for (let i = 0; i < trimmed.length; i++) {
		const ch = trimmed[i] ?? ""
		const val = B64_ALPHABET.indexOf(ch)
		if (val < 0) {
			throw new LanAuthError("包含非法的 Base64 字符", {
				code: "CRYPTO_FAILURE",
				tier: "fatal",
			})
		}
		acc = (acc << 6) | val
		bits += 6
		if (bits >= 8) {
			bits -= 8
			out[outIdx++] = (acc >>> bits) & 0xff
		}
	}
	return out
}

export interface ClientKeyPair {
	secretKey: Uint8Array
	publicKey: Uint8Array
	publicKeyB64Url: string
}

export function generateClientKeyPair(): ClientKeyPair {
	const secretKey = x25519.utils.randomSecretKey()
	const publicKey = x25519.getPublicKey(secretKey)
	return {
		secretKey,
		publicKey,
		publicKeyB64Url: bytesToBase64Url(publicKey),
	}
}

export interface DeriveV2SessionParams {
	mySecretKey: Uint8Array
	peerPublicKey: Uint8Array
	pairToken: string
	clientPublicKey: Uint8Array
	serverPublicKey: Uint8Array
}

export interface DerivedV2SessionKeys {
	sessionKey: Uint8Array
	sasCode: string
}

/**
 * Mirrors Rust `sharlayan_lan_auth::derive_v2_session_keys`:
 * - X25519 ECDH shared secret
 * - HKDF-SHA256(salt = pair_token, ikm = shared)
 * - K_enc (32B) with info = "sharlayan-lan-v2-enc" || client_pk || server_pk
 * - SAS (4 digits, "0000".."9999") with info = "sharlayan-lan-v2-sas" || client_pk || server_pk
 */
export function deriveV2SessionKeys(
	params: DeriveV2SessionParams,
): DerivedV2SessionKeys {
	const {
		mySecretKey,
		peerPublicKey,
		pairToken,
		clientPublicKey,
		serverPublicKey,
	} = params
	if (
		mySecretKey.length !== 32 ||
		peerPublicKey.length !== 32 ||
		clientPublicKey.length !== 32 ||
		serverPublicKey.length !== 32
	) {
		throw new LanAuthError("X25519 密钥长度必须为 32 字节", {
			code: "CRYPTO_FAILURE",
			tier: "fatal",
		})
	}

	let shared: Uint8Array
	try {
		shared = x25519.getSharedSecret(mySecretKey, peerPublicKey)
	} catch (cause) {
		throw new LanAuthError("公钥协商失败（非法椭圆曲线点）", {
			code: "CRYPTO_FAILURE",
			tier: "fatal",
			cause,
		})
	}

	if (shared.every((b) => b === 0)) {
		zeroizeBytes(shared)
		throw new LanAuthError("拒绝低阶 X25519 公钥", {
			code: "CRYPTO_FAILURE",
			tier: "fatal",
		})
	}

	try {
		const salt = new TextEncoder().encode(pairToken)

		const encInfo = new Uint8Array(HKDF_PREFIX_V2_ENC.length + 64)
		encInfo.set(HKDF_PREFIX_V2_ENC, 0)
		encInfo.set(clientPublicKey, HKDF_PREFIX_V2_ENC.length)
		encInfo.set(serverPublicKey, HKDF_PREFIX_V2_ENC.length + 32)
		const sessionKey = hkdf(sha256, shared, salt, encInfo, 32)

		const sasInfo = new Uint8Array(HKDF_PREFIX_V2_SAS.length + 64)
		sasInfo.set(HKDF_PREFIX_V2_SAS, 0)
		sasInfo.set(clientPublicKey, HKDF_PREFIX_V2_SAS.length)
		sasInfo.set(serverPublicKey, HKDF_PREFIX_V2_SAS.length + 32)
		const sasRaw = hkdf(sha256, shared, salt, sasInfo, 4)

		const sasNum =
			new DataView(sasRaw.buffer, sasRaw.byteOffset, 4).getUint32(0, false) %
			10_000
		const sasCode = String(sasNum).padStart(4, "0")

		return { sessionKey, sasCode }
	} finally {
		zeroizeBytes(shared)
	}
}

export function encryptV2Frame<T>(
	sessionKey: Uint8Array,
	payload: T,
	nonceOverride?: Uint8Array,
): V2CipherFrame {
	if (sessionKey.length !== 32) {
		throw new LanAuthError("会话加密密钥长度异常", {
			code: "CRYPTO_FAILURE",
			tier: "fatal",
		})
	}
	const nonce = nonceOverride ?? new Uint8Array(12)
	if (!nonceOverride) {
		globalThis.crypto.getRandomValues(nonce)
	}
	if (nonce.length !== 12) {
		throw new LanAuthError("ChaCha20-Poly1305 Nonce 长度必须为 12 字节", {
			code: "CRYPTO_FAILURE",
			tier: "fatal",
		})
	}

	const plaintext = new TextEncoder().encode(JSON.stringify(payload))
	try {
		const cipher = chacha20poly1305(sessionKey, nonce)
		const ciphertext = cipher.encrypt(plaintext)
		return {
			nonce: bytesToBase64Url(nonce),
			ciphertext: bytesToBase64Url(ciphertext),
		}
	} finally {
		zeroizeBytes(plaintext)
	}
}

export function decryptV2Frame<T = LanServerResponse>(
	sessionKey: Uint8Array,
	frame: V2CipherFrame,
): T {
	if (sessionKey.length !== 32) {
		throw new LanAuthError("会话解密密钥长度异常", {
			code: "CRYPTO_FAILURE",
			tier: "fatal",
		})
	}
	const nonce = base64FlexibleToBytes(frame.nonce)
	if (nonce.length !== 12) {
		throw new LanAuthError("响应 Nonce 长度异常", {
			code: "CRYPTO_FAILURE",
			tier: "fatal",
		})
	}
	const ciphertext = base64FlexibleToBytes(frame.ciphertext)

	let plaintext: Uint8Array
	try {
		const cipher = chacha20poly1305(sessionKey, nonce)
		plaintext = cipher.decrypt(ciphertext)
	} catch (cause) {
		throw new LanAuthError("加密响应认证标签校验失败，连接可能被干扰", {
			code: "CRYPTO_FAILURE",
			tier: "fatal",
			cause,
		})
	}

	try {
		const decoded = new TextDecoder().decode(plaintext)
		return JSON.parse(decoded) as T
	} catch (cause) {
		throw new LanAuthError("无法解析主机加密响应数据", {
			code: "PROTOCOL_ERROR",
			tier: "fatal",
			cause,
		})
	} finally {
		zeroizeBytes(plaintext)
	}
}

/**
 * Mirrors Rust `sharlayan_lan_auth::classify_credential_channel`:
 * Exact 6 ASCII alphanumeric chars (ignoring whitespace) -> `"daoyu_otp"`, else `"password"`.
 */
export function classifyCredentialChannel(
	secret: string,
): Exclude<CredentialChannel, "auto" | "secondary_otp"> {
	const compact = secret.replace(/\s+/g, "")
	if (/^[A-Za-z0-9]{6}$/.test(compact)) {
		return "daoyu_otp"
	}
	return "password"
}
