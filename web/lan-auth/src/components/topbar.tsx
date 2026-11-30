import { applyDiff } from "webjsx"

declare global {
	namespace JSX {
		interface IntrinsicElements {
			"x-topbar": {}
		}
	}
}

class TopBarComp extends HTMLElement {
	connectedCallback() {
		this.render()
	}

	render = () => {
		const content = (
			<div class="p-2 flex items-center justify-between w-full">
				<img src="https://placehold.co/50" />
				<div class="color-gray">游戏登录</div>
			</div>
		)
		applyDiff(this, content)
	}
}

customElements.define("x-topbar", TopBarComp)
