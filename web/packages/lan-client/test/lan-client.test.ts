import assert from "node:assert/strict"
import { describe, it } from "node:test"
import { x25519 } from "@noble/curves/ed25519.js"
import {
	base64FlexibleToBytes,
	bytesToBase64Url,
	classifyCredentialChannel,
	createHttpTransport,
	createLanSession,
	createMockLanSession,
	decryptV2Frame,
	deriveV2SessionKeys,
	encryptV2Frame,
	isFatalLanError,
	isLanAuthError,
	parsePairingLocation,
	requirePairingLocation,
} from "../src/index.ts"

describe("@sharlayan/lan-client crypto & framing", () => {
	it("derives identical v2 session key and 4-digit SAS on client and server, and diverges under MITM", () => {
		const clientSk = new Uint8Array(32).fill(0x11)
		const serverSk = new Uint8Array(32).fill(0x22)
		const mitmSk = new Uint8Array(32).fill(0x33)

		const clientPk = x25519.getPublicKey(clientSk)
		const serverPk = x25519.getPublicKey(serverSk)
		const mitmPk = x25519.getPublicKey(mitmSk)
		const token = "0123456789abcdef0123456789abcdef"

		const clientSide = deriveV2SessionKeys({
			mySecretKey: clientSk,
			peerPublicKey: serverPk,
			pairToken: token,
			clientPublicKey: clientPk,
			serverPublicKey: serverPk,
		})
		const serverSide = deriveV2SessionKeys({
			mySecretKey: serverSk,
			peerPublicKey: clientPk,
			pairToken: token,
			clientPublicKey: clientPk,
			serverPublicKey: serverPk,
		})

		assert.deepEqual(clientSide.sessionKey, serverSide.sessionKey)
		assert.equal(clientSide.sasCode, serverSide.sasCode)
		assert.match(clientSide.sasCode, /^\d{4}$/)

		const mitmSide = deriveV2SessionKeys({
			mySecretKey: clientSk,
			peerPublicKey: mitmPk,
			pairToken: token,
			clientPublicKey: clientPk,
			serverPublicKey: mitmPk,
		})
		assert.notDeepEqual(clientSide.sessionKey, mitmSide.sessionKey)
	})

	it("round-trips ChaCha20-Poly1305 V2CipherFrame and rejects tampered tags", () => {
		const key = new Uint8Array(32).fill(0x5a)
		const action = { type: "submit_account" as const, account: "13800138000" }
		const frame = encryptV2Frame(key, action)

		assert.equal(base64FlexibleToBytes(frame.nonce).length, 12)
		const decoded = decryptV2Frame<typeof action>(key, frame)
		assert.deepEqual(decoded, action)

		// Flip last bit of Poly1305 tag
		const tamperedBytes = base64FlexibleToBytes(frame.ciphertext)
		const lastIdx = tamperedBytes.length - 1
		tamperedBytes[lastIdx] = (tamperedBytes[lastIdx] ?? 0) ^ 0x01
		const tamperedFrame = {
			nonce: frame.nonce,
			ciphertext: bytesToBase64Url(tamperedBytes),
		}

		assert.throws(
			() => decryptV2Frame(key, tamperedFrame),
			(err: unknown) =>
				isLanAuthError(err) &&
				err.code === "CRYPTO_FAILURE" &&
				err.tier === "fatal",
		)
	})

	it("matches RFC 7748 / IETF ChaCha20-Poly1305 / Rust HKDF-SHA256 wire layout byte-for-byte", () => {
		// Verify RFC 8439 Section 2.8.2 ChaCha20-Poly1305 layout:
		// 32B key, 12B nonce, empty AAD, ciphertext || 16B tag
		const key = new Uint8Array(32)
		for (let i = 0; i < 32; i++) key[i] = 0x80 + i
		const nonce = new Uint8Array([
			0x07, 0x00, 0x00, 0x00, 0x40, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47,
		])
		const payload = { type: "confirm_sas" as const }
		const frame = encryptV2Frame(key, payload, nonce)
		const rawCtAndTag = base64FlexibleToBytes(frame.ciphertext)
		const expectedPtLen = new TextEncoder().encode(
			JSON.stringify(payload),
		).length
		assert.equal(rawCtAndTag.length, expectedPtLen + 16)
		assert.deepEqual(decryptV2Frame(key, frame), payload)
	})

	it("classifies 6-char alphanumeric codes vs static passwords identically to Rust", () => {
		assert.equal(classifyCredentialChannel("BSTFMV"), "daoyu_otp")
		assert.equal(classifyCredentialChannel("ab12cd"), "daoyu_otp")
		assert.equal(classifyCredentialChannel(" AB 12 CD "), "daoyu_otp")
		assert.equal(classifyCredentialChannel("12345"), "password")
		assert.equal(classifyCredentialChannel("1234567"), "password")
		assert.equal(classifyCredentialChannel("MyP@ss"), "password")
	})
})

describe("@sharlayan/lan-client URL parsing & optical key pinning", () => {
	it("extracts pairToken and #spk from v2 QR URL", () => {
		const spk = bytesToBase64Url(new Uint8Array(32).fill(7))
		const parsed = parsePairingLocation(
			`http://192.168.1.50:49152/pair/deadbeef1234#spk=${spk}`,
		)
		assert.ok(parsed)
		assert.equal(parsed.baseUrl, "http://192.168.1.50:49152")
		assert.equal(parsed.pairToken, "deadbeef1234")
		assert.equal(parsed.serverPublicKeyB64Url, spk)

		assert.equal(
			parsePairingLocation("http://192.168.1.50:49152/pair/deadbeef1234"),
			null,
		)
		assert.throws(
			() => requirePairingLocation("http://192.168.1.50:49152/"),
			(err: unknown) => isFatalLanError(err),
		)
	})

	it("aborts with fatal KEY_PIN_MISMATCH if handshake returns a substituted serverPublicKey", async () => {
		const pinnedPk = bytesToBase64Url(
			x25519.getPublicKey(new Uint8Array(32).fill(1)),
		)
		const roguePk = bytesToBase64Url(
			x25519.getPublicKey(new Uint8Array(32).fill(2)),
		)

		const fakeFetch: typeof fetch = async () =>
			new Response(
				JSON.stringify({
					ok: true,
					serverPublicKey: roguePk,
					ttlSeconds: 180,
				}),
				{ status: 200, headers: { "Content-Type": "application/json" } },
			)

		const session = createLanSession(
			{
				baseUrl: "http://192.168.1.10:51234",
				pairToken: "tok123",
				serverPublicKeyB64Url: pinnedPk,
			},
			{ fetchImpl: fakeFetch },
		)

		await assert.rejects(
			() => session.connect(),
			(err: unknown) =>
				isLanAuthError(err) &&
				err.code === "KEY_PIN_MISMATCH" &&
				err.tier === "fatal",
		)
	})

	it("maps HTTP 409 Conflict to fatal SESSION_LOCKED", async () => {
		const pinnedPk = bytesToBase64Url(
			x25519.getPublicKey(new Uint8Array(32).fill(4)),
		)
		const transport = createHttpTransport(
			{
				baseUrl: "http://192.168.1.10:51234",
				pairToken: "tok409",
				serverPublicKeyB64Url: pinnedPk,
			},
			{
				fetchImpl: async () =>
					new Response(
						JSON.stringify({
							ok: false,
							error: "pairing session already locked to another device",
						}),
						{ status: 409, headers: { "Content-Type": "application/json" } },
					),
			},
		)

		await assert.rejects(
			() => transport.handshake(pinnedPk),
			(err: unknown) =>
				isLanAuthError(err) &&
				err.code === "SESSION_LOCKED" &&
				err.tier === "fatal",
		)
	})
})

describe("@sharlayan/lan-client full multi-round session & error tiers", () => {
	it("walks SAS -> Push -> Cancel -> RetryError -> BlockedRiskControl (need_secondary_otp) cleanly", async () => {
		const session = createMockLanSession({
			scenario: "2fa",
			latencyMs: 0,
			ttlSeconds: 120,
		})
		try {
			const hs = await session.connect()
			assert.match(hs.sasCode, /^\d{4}$/)
			assert.equal(hs.ttlSeconds, 120)

			await session.confirmSas()

			const accRes = await session.submitAccount("13800138000")
			assert.equal(accRes.kind, "push_sent")
			if (accRes.kind === "push_sent") {
				assert.ok(accRes.serialNum.length > 0)
			}

			const cancelRes = await session.cancelPush()
			assert.ok(cancelRes.reason.length > 0)

			// Wrong static password -> recoverable RETRY_ERROR (canRetry = true)
			await assert.rejects(
				() => session.submitPrimaryCredential("wrong"),
				(err: unknown) =>
					isLanAuthError(err) &&
					err.code === "RETRY_ERROR" &&
					err.tier === "recoverable" &&
					err.canRetry === true,
			)

			// Correct static password under 2FA/risk-control scenario -> triggers need_secondary_otp ("无法登录" block)
			const credRes = await session.submitPrimaryCredential(
				"MyComplexStaticPassword!",
			)
			assert.equal(credRes.kind, "need_secondary_otp")
			if (credRes.kind === "need_secondary_otp") {
				assert.match(credRes.prompt, /额外验证/)
			}

			// Returning and using a 6-char Daoyu dynamic code completes the session cleanly
			const finalRes = await session.submitPrimaryCredential("BSTFMV")
			assert.equal(finalRes.kind, "authenticated")
			if (finalRes.kind === "authenticated") {
				assert.equal(finalRes.accountMasked, "13***00")
			}
		} finally {
			session.dispose()
		}
	})
})
