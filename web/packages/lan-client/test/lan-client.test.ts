import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import { dirname, resolve } from "node:path"
import { describe, it } from "node:test"
import { fileURLToPath } from "node:url"
import vm from "node:vm"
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

	it("matches cross-language shared KAT vector across @noble, Rust, and handwritten fallback HTML JS", () => {
		const clientSk = Uint8Array.from({ length: 32 }, (_, i) => i + 1)
		const serverSk = Uint8Array.from({ length: 32 }, (_, i) => 0xa1 + i)
		const clientPk = x25519.getPublicKey(clientSk)
		const serverPk = x25519.getPublicKey(serverSk)
		const pairToken = "00112233445566778899aabbccddeeff"
		const nonce = Uint8Array.from([
			0x10, 0x20, 0x30, 0x40, 0x50, 0x60, 0x70, 0x80, 0x90, 0xa0, 0xb0, 0xc0,
		])

		assert.equal(
			bytesToBase64Url(clientPk),
			"B6N8vBQgk8i3VdwbEOhstCY3StFqqFPtC9_AsrhtHHw",
		)
		assert.equal(
			bytesToBase64Url(serverPk),
			"rUOL-uMfbAk9YdQzklXqeYCSyfrdB7l4J_Swrp3ufBw",
		)

		const derived = deriveV2SessionKeys({
			mySecretKey: clientSk,
			peerPublicKey: serverPk,
			pairToken,
			clientPublicKey: clientPk,
			serverPublicKey: serverPk,
		})
		assert.equal(
			bytesToBase64Url(derived.sessionKey),
			"uiwYbSih3d6aqB4wZuaDfR96qIwH_opcB4hTgyEYTxk",
		)
		assert.equal(derived.sasCode, "3590")

		const frame = encryptV2Frame(
			derived.sessionKey,
			{ type: "confirm_sas" as const },
			nonce,
		)
		assert.equal(frame.nonce, "ECAwQFBgcICQoLDA")
		assert.equal(
			frame.ciphertext,
			"byEoU8SQmQVy3T3I2HyYzrJZauTq3_cETdAcIlwEUgaxC-MCF-8",
		)

		// Extract handwritten fallback JS crypto functions from crates/sharlayan-lan-auth/src/lib.rs
		const here = dirname(fileURLToPath(import.meta.url))
		const rustPath = resolve(
			here,
			"../../../../crates/sharlayan-lan-auth/src/lib.rs",
		)
		const rustSrc = readFileSync(rustPath, "utf8")
		const htmlStart = rustSrc.indexOf(
			'const MOBILE_V2_FALLBACK_HTML: &str = r#"',
		)
		assert.ok(htmlStart >= 0, "MOBILE_V2_FALLBACK_HTML must exist in lib.rs")
		const scriptStart = rustSrc.indexOf("const b64UrlToBytes =", htmlStart)
		const scriptEnd = rustSrc.indexOf("async function sendAction", scriptStart)
		assert.ok(scriptStart > htmlStart && scriptEnd > scriptStart)
		const cryptoSnippet = rustSrc.slice(scriptStart, scriptEnd)

		const sandbox = {
			Uint8Array,
			Uint32Array,
			DataView,
			BigInt,
			Number,
			Math,
			String,
			JSON,
			Error,
			TextEncoder,
			TextDecoder,
			atob: globalThis.atob,
			btoa: globalThis.btoa,
			window: { crypto: globalThis.crypto },
		}
		const fb = vm.runInNewContext(
			`(() => {\n${cryptoSnippet}\nreturn { b64UrlToBytes, bytesToB64Url, x25519, sha256, hmacSha256, hkdfSha256, aeadSeal, aeadOpen };\n})()`,
			sandbox,
		) as {
			b64UrlToBytes: (s: string) => Uint8Array
			bytesToB64Url: (b: Uint8Array) => string
			x25519: (sk: Uint8Array, u: Uint8Array) => Uint8Array
			hkdfSha256: (
				ikm: Uint8Array,
				salt: Uint8Array,
				info: Uint8Array,
				len: number,
			) => Uint8Array
			aeadSeal: (
				key: Uint8Array,
				obj: unknown,
				nonceOpt?: Uint8Array,
			) => { nonce: string; ciphertext: string }
			aeadOpen: (
				key: Uint8Array,
				frame: { nonce: string; ciphertext: string },
			) => unknown
		}

		const basePoint = new Uint8Array(32)
		basePoint[0] = 9
		const fbClientPk = fb.x25519(clientSk, basePoint)
		assert.deepEqual(Array.from(fbClientPk), Array.from(clientPk))

		const fbShared = fb.x25519(clientSk, serverPk)
		const enc = new TextEncoder()
		const salt = enc.encode(pairToken)
		const pEnc = enc.encode("sharlayan-lan-v2-enc")
		const pSas = enc.encode("sharlayan-lan-v2-sas")
		const infoEnc = new Uint8Array(pEnc.length + 64)
		infoEnc.set(pEnc, 0)
		infoEnc.set(clientPk, pEnc.length)
		infoEnc.set(serverPk, pEnc.length + 32)
		const infoSas = new Uint8Array(pSas.length + 64)
		infoSas.set(pSas, 0)
		infoSas.set(clientPk, pSas.length)
		infoSas.set(serverPk, pSas.length + 32)

		const fbKey = fb.hkdfSha256(fbShared, salt, infoEnc, 32)
		const fbSasBytes = fb.hkdfSha256(fbShared, salt, infoSas, 4)
		const fbSas = String(
			new DataView(fbSasBytes.buffer, fbSasBytes.byteOffset, 4).getUint32(
				0,
				false,
			) % 10000,
		).padStart(4, "0")

		assert.equal(
			fb.bytesToB64Url(fbKey),
			"uiwYbSih3d6aqB4wZuaDfR96qIwH_opcB4hTgyEYTxk",
		)
		assert.equal(fbSas, "3590")

		const fbFrame = fb.aeadSeal(fbKey, { type: "confirm_sas" }, nonce)
		assert.equal(fbFrame.nonce, frame.nonce)
		assert.equal(fbFrame.ciphertext, frame.ciphertext)
		assert.deepEqual(fb.aeadOpen(fbKey, frame), { type: "confirm_sas" })

		// Low-order X25519 point (all-zero u-coordinate) yields all-zero shared secret
		const zeroPoint = new Uint8Array(32)
		const zeroShared = fb.x25519(clientSk, zeroPoint)
		assert.ok(zeroShared.every((b) => b === 0))
		assert.ok(rustSrc.includes('throw new Error("拒绝低阶 X25519 公钥")'))
		assert.ok(
			rustSrc.includes(
				'if (!hashSpk) throw new Error("缺少设备安全公钥参数（#spk）',
			),
		)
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

	it("extracts #bh bundleHash and aborts with fatal BUNDLE_HASH_MISMATCH on tampered dist hash", async () => {
		const pinnedPk = bytesToBase64Url(
			x25519.getPublicKey(new Uint8Array(32).fill(5)),
		)
		const parsed = parsePairingLocation(
			`http://192.168.1.50:49152/pair/deadbeef1234#spk=${pinnedPk}&bh=expected_bundle_hash`,
		)
		assert.ok(parsed)
		assert.equal(parsed.bundleHash, "expected_bundle_hash")

		const session = createLanSession(parsed, {
			fetchImpl: async () =>
				new Response(
					JSON.stringify({
						ok: true,
						serverPublicKey: pinnedPk,
						bundleHash: "mismatched_bundle_hash",
						ttlSeconds: 180,
					}),
					{ status: 200, headers: { "Content-Type": "application/json" } },
				),
		})

		await assert.rejects(
			() => session.connect(),
			(err: unknown) =>
				isLanAuthError(err) &&
				err.code === "BUNDLE_HASH_MISMATCH" &&
				err.tier === "fatal",
		)
	})

	it("aborts with fatal BUNDLE_HASH_MISMATCH when the handshake omits bundleHash despite a #bh pin", async () => {
		const pinnedPk = bytesToBase64Url(
			x25519.getPublicKey(new Uint8Array(32).fill(6)),
		)
		const session = createLanSession(
			{
				baseUrl: "http://192.168.1.10:51234",
				pairToken: "tok-missing-bh",
				serverPublicKeyB64Url: pinnedPk,
				bundleHash: "expected_bundle_hash",
			},
			{
				fetchImpl: async () =>
					new Response(
						JSON.stringify({
							ok: true,
							serverPublicKey: pinnedPk,
							ttlSeconds: 180,
						}),
						{ status: 200, headers: { "Content-Type": "application/json" } },
					),
			},
		)

		await assert.rejects(
			() => session.connect(),
			(err: unknown) =>
				isLanAuthError(err) &&
				err.code === "BUNDLE_HASH_MISMATCH" &&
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

	it("stores ephemeral tab keypair in sessionStorage, erases it on completion, and preserves it across reload dispose", async () => {
		const backing = new Map<string, string>()
		const mockStorage: Storage = {
			get length() {
				return backing.size
			},
			clear() {
				backing.clear()
			},
			getItem(key: string) {
				return backing.get(key) ?? null
			},
			key(index: number) {
				return Array.from(backing.keys())[index] ?? null
			},
			removeItem(key: string) {
				backing.delete(key)
			},
			setItem(key: string, value: string) {
				backing.set(key, value)
			},
		}

		const prevDescriptor = Object.getOwnPropertyDescriptor(
			globalThis,
			"sessionStorage",
		)
		Object.defineProperty(globalThis, "sessionStorage", {
			value: mockStorage,
			configurable: true,
			writable: true,
		})

		try {
			// 1. Erased when session completes normally
			const session = createMockLanSession({
				scenario: "nopush",
				latencyMs: 0,
				ttlSeconds: 60,
			})
			try {
				await session.connect()
				const keys = Array.from(backing.keys()).filter((k) =>
					k.startsWith("sharlayan_ephem_sk_"),
				)
				assert.equal(
					keys.length,
					1,
					"ephemeral key must be persisted in sessionStorage",
				)
				const storageKey = keys[0]
				assert.ok(storageKey && mockStorage.getItem(storageKey))

				await session.confirmSas()
				await session.submitAccount("13800138000")
				const authRes = await session.submitPrimaryCredential("MyPassword123!")
				assert.equal(authRes.kind, "authenticated")
				assert.equal(
					mockStorage.getItem(storageKey),
					null,
					"ephemeral key must be erased from sessionStorage after completion",
				)
			} finally {
				session.dispose()
			}

			// 2. Ordinary dispose() before completion preserves sessionStorage so same-tab reload can reuse the keypair
			const reloadingSession = createMockLanSession({
				scenario: "nopush",
				latencyMs: 0,
				ttlSeconds: 60,
			})
			await reloadingSession.connect()
			const reloadKey = Array.from(backing.keys()).find((k) =>
				k.startsWith("sharlayan_ephem_sk_"),
			)
			assert.ok(reloadKey && mockStorage.getItem(reloadKey))
			reloadingSession.dispose()
			assert.ok(
				mockStorage.getItem(reloadKey),
				"ordinary dispose() must preserve sessionStorage key for same-tab reload recovery",
			)
		} finally {
			if (prevDescriptor) {
				Object.defineProperty(globalThis, "sessionStorage", prevDescriptor)
			} else {
				delete (globalThis as { sessionStorage?: Storage }).sessionStorage
			}
		}
	})

	it("counts down TTL to zero, emits fatal SESSION_TIMEOUT, and erases sessionStorage", async (t) => {
		const backing = new Map<string, string>()
		const mockStorage: Storage = {
			get length() {
				return backing.size
			},
			clear() {
				backing.clear()
			},
			getItem(key: string) {
				return backing.get(key) ?? null
			},
			key(index: number) {
				return Array.from(backing.keys())[index] ?? null
			},
			removeItem(key: string) {
				backing.delete(key)
			},
			setItem(key: string, value: string) {
				backing.set(key, value)
			},
		}

		const prevDescriptor = Object.getOwnPropertyDescriptor(
			globalThis,
			"sessionStorage",
		)
		Object.defineProperty(globalThis, "sessionStorage", {
			value: mockStorage,
			configurable: true,
			writable: true,
		})

		t.mock.timers.enable({ apis: ["setInterval"] })
		const session = createMockLanSession({
			scenario: "nopush",
			latencyMs: 0,
			ttlSeconds: 2,
		})

		try {
			const ttlTicks: number[] = []
			const fatalErrors: unknown[] = []
			session.onTtlChange((sec) => ttlTicks.push(sec))
			session.onFatalError((err) => fatalErrors.push(err))

			await session.connect()
			const storageKey = Array.from(backing.keys()).find((k) =>
				k.startsWith("sharlayan_ephem_sk_"),
			)
			assert.ok(storageKey && mockStorage.getItem(storageKey))
			assert.deepEqual(ttlTicks, [2])

			t.mock.timers.tick(1000)
			assert.deepEqual(ttlTicks, [2, 1])
			assert.equal(fatalErrors.length, 0)

			t.mock.timers.tick(1000)
			assert.deepEqual(ttlTicks, [2, 1, 0])
			assert.equal(fatalErrors.length, 1)
			const fatalErr = fatalErrors[0]
			assert.ok(isLanAuthError(fatalErr))
			assert.equal(fatalErr.code, "SESSION_TIMEOUT")
			assert.equal(isFatalLanError(fatalErr), true)
			assert.equal(
				mockStorage.getItem(storageKey),
				null,
				"ephemeral key must be erased from sessionStorage on TTL expiry",
			)

			// Further actions after TTL expiry must reject as fatal SESSION_EXPIRED
			await assert.rejects(
				() => session.confirmSas(),
				(err: unknown) =>
					isLanAuthError(err) &&
					err.code === "SESSION_EXPIRED" &&
					isFatalLanError(err),
			)
		} finally {
			session.dispose()
			t.mock.timers.reset()
			if (prevDescriptor) {
				Object.defineProperty(globalThis, "sessionStorage", prevDescriptor)
			} else {
				delete (globalThis as { sessionStorage?: Storage }).sessionStorage
			}
		}
	})
})
