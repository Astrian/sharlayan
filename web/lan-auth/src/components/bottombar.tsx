import { applyDiff } from "webjsx"

declare global {
	namespace JSX {
		interface IntrinsicElements {
			"x-bottombar": {}
		}
	}
}

class BottomBarComp extends HTMLElement {
	connectedCallback() {
		this.render()
	}

	render = () => {
		const content = <>
			{/* Operation overtime counter */}
			<div class="p-2 pt-0 text-xs text-gray">59</div>
		</>
		applyDiff(this, content)
	}
}

customElements.define("x-bottombar", BottomBarComp)
