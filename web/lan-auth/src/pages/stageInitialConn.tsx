import { applyDiff } from "webjsx"

declare global {
	namespace JSX {
		interface IntrinsicElements {
			"x-stage-initial-conn": {
				onconfirmed?: (e: CustomEvent) => void
			}
		}
	}
}

class StageInitialConn extends HTMLElement {
	counter = 0

	connectedCallback() {
		this.render()
	}

	render = () => {
		const content = (
			<div class="flex flex-col gap-8">
				<h1 class="text-2xl font-bold">确认验证码</h1>
				<div class="
					w-full py-4
					font-mono text-6xl text-amber-500
					bg-amber-100 border-2 border-amber-200 rounded rounded-lg
					flex justify-center items-center
				">
					123<span class="text-amber-300">&middot;</span>456
				</div>
				<p>请确认在另一台设备上已经看到相同的验证码。</p>
				<p class="">这一步骤可以帮助 Sharlayan 确认与这台手机的连接链路是安全可靠的。<a href="#" class="text-emerald-500">了解更多...</a></p>
				<div class="flex justify-between items-center">
					<div></div>
					<button
						class="
							text-white text-2xl
							bg-emerald-500
							rounded-full w-16 h-16
							focus:outline-emerald-500 focus:outline-2 focus:outline-offset-4
							active:bg-emerald-400 active:inset-shadow-xl
							shadow-md shadow-emerald-500/50 active:shadow-lg
							transition
						"
						onclick={this.codeConfirm}
					>
						<i class="ri-check-line" />
					</button>
				</div>
			</div>
		)
		applyDiff(this, content)
	}

	codeConfirm = () => {
		this.dispatchEvent(
			new CustomEvent("confirmed", {
				bubbles: true
			})
		)
	}
}

customElements.define("x-stage-initial-conn", StageInitialConn)
