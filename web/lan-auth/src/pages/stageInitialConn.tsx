import { renderLightDom } from "../render"

declare global {
	namespace JSX {
		interface IntrinsicElements {
			"x-stage-initial-conn": {
				sasCode?: string
				loading?: boolean
				errorMsg?: string
				onconfirmed?: (e: CustomEvent) => void
			}
		}
	}
}

class StageInitialConn extends HTMLElement {
	private _sasCode = ""
	private _loading = false
	private _errorMsg = ""

	get sasCode() {
		return this._sasCode
	}

	set sasCode(value: string | undefined) {
		this._sasCode = value ?? ""
		if (this.isConnected) {
			this.render()
		}
	}

	get loading() {
		return this._loading
	}

	set loading(value: boolean | undefined) {
		this._loading = Boolean(value)
		if (this.isConnected) {
			this.render()
		}
	}

	get errorMsg() {
		return this._errorMsg
	}

	set errorMsg(value: string | undefined) {
		this._errorMsg = value ?? ""
		if (this.isConnected) {
			this.render()
		}
	}

	connectedCallback() {
		this.render()
	}

	render = () => {
		const ready = Boolean(this._sasCode) && !this._loading

		const content = (
			<div class="flex flex-col gap-8">
				<h1 class="text-2xl font-bold">确认验证码</h1>
				<div
					class="
						w-full py-4
						font-mono text-6xl tracking-widest text-amber-500
						bg-amber-100 border-2 border-amber-200 rounded rounded-lg
						flex justify-center items-center
					"
				>
					{this._sasCode ? (
						this._sasCode
					) : (
						<span class="text-amber-300">&middot;&middot;&middot;&middot;</span>
					)}
				</div>
				<p>请确认在另一台设备上已经看到相同的验证码。</p>
				<p>
					这一步骤用于确认登录设备，并确保登录过程安全可靠。如需使用静态密码登录且目前在公共
					Wi-Fi 环境下，建议切换到个人热点再进行登录。
					{/* Placeholder: will link to repository wiki */}
					{/* <a
						href="https://github.com/Astrian/sharlayan/wiki"
						target="_blank"
						rel="noopener noreferrer"
						class="text-emerald-500"
					>
						了解更多...
					</a> */}
				</p>
				{this._errorMsg ? (
					<div
						role="alert"
						class="flex items-start gap-2 rounded-lg border border-red-300 bg-red-50 p-3 text-sm text-red-600 dark:border-red-800 dark:bg-red-950/40 dark:text-red-400"
					>
						<i class="ri-error-warning-line text-lg leading-5 shrink-0" />
						<span>{this._errorMsg}</span>
					</div>
				) : null}
				<div class="flex justify-between items-center">
					<div />
					<button
						type="button"
						class="
							text-white text-2xl
							bg-emerald-500
							rounded-full w-16 h-16
							focus:outline-emerald-500 focus:outline-2 focus:outline-offset-4
							active:bg-emerald-400 active:inset-shadow-xl
							shadow-md shadow-emerald-500/50 active:shadow-lg
							transition
							disabled:bg-gray-500 disabled:shadow-gray-500/30 disabled:active:bg-gray-500 disabled:cursor-not-allowed
						"
						disabled={!ready}
						onclick={this.codeConfirm}
					>
						<div class="flex items-center justify-center">
							{this._loading || !this._sasCode ? (
								<i class="ri-loader-3-line animate-spin" />
							) : (
								<i class="ri-check-line" />
							)}
						</div>
					</button>
				</div>
			</div>
		)
		renderLightDom(this, content)
	}

	codeConfirm = () => {
		if (!this._sasCode || this._loading) return
		this.dispatchEvent(
			new CustomEvent("confirmed", {
				bubbles: true,
			}),
		)
	}
}

customElements.define("x-stage-initial-conn", StageInitialConn)
