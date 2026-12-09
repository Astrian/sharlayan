import { createHash } from "node:crypto"
import { readdirSync, readFileSync, statSync, writeFileSync } from "node:fs"
import { join, posix, relative, sep } from "node:path"
import UnoCSS from "unocss/vite"
import { defineConfig, type Plugin, type ResolvedConfig } from "vite"

function collectDistFiles(rootDir: string, currentDir = rootDir): string[] {
	const results: string[] = []
	for (const entry of readdirSync(currentDir)) {
		const fullPath = join(currentDir, entry)
		const st = statSync(fullPath)
		if (st.isDirectory()) {
			results.push(...collectDistFiles(rootDir, fullPath))
		} else if (st.isFile()) {
			const relPosix = relative(rootDir, fullPath).split(sep).join(posix.sep)
			if (relPosix !== "sha256sums.txt") {
				results.push(relPosix)
			}
		}
	}
	return results.sort()
}

function injectSubresourceIntegrity(outDir: string): void {
	const indexPath = join(outDir, "index.html")
	let html: string
	try {
		html = readFileSync(indexPath, "utf8")
	} catch {
		return
	}

	const computeSri384 = (assetHref: string): string | null => {
		const cleanRel = assetHref.replace(/^\//, "")
		if (!cleanRel || cleanRel.includes("..")) {
			return null
		}
		try {
			const bytes = readFileSync(join(outDir, cleanRel))
			const b64 = createHash("sha384").update(bytes).digest("base64")
			return `sha384-${b64}`
		} catch {
			return null
		}
	}

	const withScriptSri = html.replace(
		/<script\b([^>]*?)\bsrc="(\/assets\/[^"]+)"([^>]*)>/g,
		(full, before: string, src: string, after: string) => {
			if (full.includes("integrity=")) {
				return full
			}
			const sri = computeSri384(src)
			return sri
				? `<script${before}src="${src}" integrity="${sri}"${after}>`
				: full
		},
	)

	const withAllSri = withScriptSri.replace(
		/<link\b([^>]*?)\bhref="(\/assets\/[^"]+)"([^>]*)>/g,
		(full, before: string, href: string, after: string) => {
			if (!full.includes('rel="stylesheet"') || full.includes("integrity=")) {
				return full
			}
			const sri = computeSri384(href)
			return sri
				? `<link${before}href="${href}" integrity="${sri}"${after}>`
				: full
		},
	)

	if (withAllSri !== html) {
		writeFileSync(indexPath, withAllSri, "utf8")
	}
}

function sharlayanDistIntegrityPlugin(): Plugin {
	let resolvedOutDir = "dist"
	return {
		name: "sharlayan-dist-integrity",
		apply: "build",
		configResolved(cfg: ResolvedConfig) {
			resolvedOutDir = join(cfg.root, cfg.build.outDir)
		},
		closeBundle() {
			injectSubresourceIntegrity(resolvedOutDir)
			const files = collectDistFiles(resolvedOutDir)
			const lines = files.map((relPosix) => {
				const bytes = readFileSync(join(resolvedOutDir, relPosix))
				const hex = createHash("sha256").update(bytes).digest("hex")
				return `${hex}  ${relPosix}`
			})
			writeFileSync(
				join(resolvedOutDir, "sha256sums.txt"),
				`${lines.join("\n")}\n`,
				"utf8",
			)
		},
	}
}

export default defineConfig({
	plugins: [UnoCSS(), sharlayanDistIntegrityPlugin()],
	esbuild: {
		jsxImportSource: "webjsx",
	},
})
