import { renderLightDom } from "../render"

declare global {
	namespace JSX {
		interface IntrinsicElements {
			"x-topbar": Record<string, never>
		}
	}
}

class TopBarComp extends HTMLElement {
	connectedCallback() {
		this.render()
	}

	render = () => {
		const content = (
			<div class="p-4 flex items-center justify-between w-full">
				<img src="https://placehold.co/50" alt="Sharlayan" />
				<div class="color-gray">游戏登录</div>
			</div>
		)
		renderLightDom(this, content)
	}
}

customElements.define("x-topbar", TopBarComp)
