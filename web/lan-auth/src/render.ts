import { applyDiff } from "webjsx"

const HOST_ROOT = Symbol("sharlayanLightDomRoot")

type HostedCustomElement = HTMLElement & {
	[HOST_ROOT]?: HTMLDivElement
}

/**
 * Renders Light-DOM custom element internals into a dedicated `display: contents` child container
 * so parent `applyDiff(stageHost, <x-stage-... prop={updated} />)` passes never collide with the
 * custom element's own `__webjsx_props.children` cache and wipe `innerHTML`.
 */
export function renderLightDom(host: HTMLElement, content: JSX.Element): void {
	const el = host as HostedCustomElement
	let root = el[HOST_ROOT]
	if (!root) {
		root = document.createElement("div")
		root.style.display = "contents"
		el[HOST_ROOT] = root
	}
	if (root.parentNode !== el) {
		el.appendChild(root)
	}
	applyDiff(root, content)
}
