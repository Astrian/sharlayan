import { renderLightDom } from "../render"

declare global {
	namespace JSX {
		interface IntrinsicElements {
			"x-stage-secondary-otp": Record<string, never>
		}
	}
}

class StageSecondaryOtp extends HTMLElement {
	connectedCallback() {
		this.render()
	}

	render = () => {
		const content = (
			<div class="flex flex-col gap-8">
				<h1 class="text-2xl font-bold">无法登录</h1>
				<i class="ri-error-warning-line text-6xl text-red-500" />
				<p>
					服务器要求你进行额外验证。这导致 Sharlayan 无法直接登录到你的通行证。
				</p>
				<p>
					这可能是因为你在异地登录、行为异常所导致的风控。在特殊时期，从海外登录的玩家可能也会受到影响。
				</p>
				<p class="text-gray">
					你可以尝试在手机上绑定「叨鱼」app，以便使用其他方式登录。
				</p>
			</div>
		)
		renderLightDom(this, content)
	}
}

customElements.define("x-stage-secondary-otp", StageSecondaryOtp)
