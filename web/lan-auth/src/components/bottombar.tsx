import { renderLightDom } from "../render"

declare global {
	namespace JSX {
		interface IntrinsicElements {
			"x-bottombar": {
				remainingSeconds?: number | null
				completed?: boolean
				ref?: (el: Node | null) => void
			}
		}
	}
}

class BottomBarComp extends HTMLElement {
	private _remainingSeconds: number | null = null
	private _completed = false

	get remainingSeconds() {
		return this._remainingSeconds
	}

	set remainingSeconds(value: number | null | undefined) {
		this._remainingSeconds = value ?? null
		if (this.isConnected) {
			this.render()
		}
	}

	get completed() {
		return this._completed
	}

	set completed(value: boolean | undefined) {
		this._completed = Boolean(value)
		if (this.isConnected) {
			this.render()
		}
	}

	connectedCallback() {
		this.render()
	}

	render = () => {
		const isUrgent =
			!this._completed &&
			this._remainingSeconds !== null &&
			this._remainingSeconds <= 30
		const text = this._completed
			? ""
			: this._remainingSeconds !== null
				? String(this._remainingSeconds)
				: "--"

		const content = (
			<div
				class={`p-2 pt-0 text-xs ${isUrgent ? "text-amber-500 font-medium" : "text-gray"}`}
			>
				{text}
			</div>
		)
		renderLightDom(this, content)
	}
}

customElements.define("x-bottombar", BottomBarComp)
