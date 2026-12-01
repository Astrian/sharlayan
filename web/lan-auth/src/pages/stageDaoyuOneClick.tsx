import { renderLightDom } from "../render"

declare global {
	namespace JSX {
		interface IntrinsicElements {
			"x-stage-daoyu-one-click": {
				serialNum?: string
				switching?: boolean
				"onswitch-password"?: (e: CustomEvent) => void
			}
		}
	}
}

class StageDaoyuOneClickComp extends HTMLElement {
	private _serialNum = ""
	private _switching = false

	get serialNum() {
		return this._serialNum
	}

	set serialNum(value: string | undefined) {
		this._serialNum = value ?? ""
		if (this.isConnected) {
			this.render()
		}
	}

	get switching() {
		return this._switching
	}

	set switching(value: boolean | undefined) {
		this._switching = Boolean(value)
		if (this.isConnected) {
			this.render()
		}
	}

	connectedCallback() {
		this.render()
	}

	switchPassword = () => {
		if (this._switching) return
		this.dispatchEvent(
			new CustomEvent("switch-password", {
				bubbles: true,
				composed: true,
			}),
		)
	}

	render = () => {
		const content = (
			<div class="flex flex-col gap-8">
				<h1 class="text-2xl font-bold">一键登录</h1>
				<p>请从手机上找到「叨鱼」app 的对应登录请求，并确认登录。</p>
				{this._serialNum ? (
					<p>
						请确认登录请求中显示如下登录码：
						<br />
						<span class="font-semibold font-mono text-xl">
							{this._serialNum}
						</span>
					</p>
				) : null}
				<div class="flex justify-between items-center">
					<button
						type="button"
						class="text-emerald-500 disabled:opacity-50"
						disabled={this._switching}
						onclick={this.switchPassword}
					>
						改为使用密码
					</button>
					<button
						type="button"
						class="
							text-white text-2xl
							bg-emerald-500
							rounded-full w-16 h-16
							focus:outline-emerald-500 focus:outline-2 focus:outline-offset-4
							active:bg-emerald-400
							shadow-md shadow-emerald-500/50 active:shadow-lg
							transition
							disabled:bg-gray-500 disabled:shadow-gray-500 disabled:active:bg-gray-500 disabled:active:shadow-md
						"
						disabled
					>
						<div class="flex items-center justify-center">
							<i class="ri-loader-3-line animate-spin" />
						</div>
					</button>
				</div>
			</div>
		)
		renderLightDom(this, content)
	}
}

customElements.define("x-stage-daoyu-one-click", StageDaoyuOneClickComp)
