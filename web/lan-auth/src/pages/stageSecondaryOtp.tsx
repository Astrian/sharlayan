import { renderLightDom } from "../render"

declare global {
	namespace JSX {
		interface IntrinsicElements {
			"x-stage-secondary-otp": {
				"onreturn-otp"?: (e: CustomEvent) => void
			}
		}
	}
}

class StageSecondaryOtp extends HTMLElement {
	connectedCallback() {
		this.render()
	}

	returnToOtp = () => {
		this.dispatchEvent(
			new CustomEvent("return-otp", {
				bubbles: true,
				composed: true,
			}),
		)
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
					你可以尝试在手机上绑定「叨鱼」app，并改用 6 位叨鱼动态密码登录。
				</p>
				<div class="flex items-center">
					<button
						type="button"
						class="rounded-lg border border-emerald-500 px-4 py-2 text-emerald-600 dark:text-emerald-400 active:bg-emerald-500/10 transition"
						onclick={this.returnToOtp}
					>
						返回改用动态码登录
					</button>
				</div>
			</div>
		)
		renderLightDom(this, content)
	}
}

customElements.define("x-stage-secondary-otp", StageSecondaryOtp)
