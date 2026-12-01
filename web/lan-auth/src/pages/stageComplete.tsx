import { renderLightDom } from "../render"

declare global {
	namespace JSX {
		interface IntrinsicElements {
			"x-stage-complete": Record<string, never>
		}
	}
}

class StageCompleteComp extends HTMLElement {
	connectedCallback() {
		this.render()
	}

	render = () => {
		const content = (
			<div class="flex flex-col gap-8">
				<h1 class="text-2xl font-bold">登录完成</h1>
				<i class="ri-check-line text-6xl text-emerald-500" />
				<p>登录已经完成，请回到另一台设备上启动或更新游戏。</p>
				<p>你现在已经可以安全地关闭当前页面。</p>
			</div>
		)
		renderLightDom(this, content)
	}
}

customElements.define("x-stage-complete", StageCompleteComp)
