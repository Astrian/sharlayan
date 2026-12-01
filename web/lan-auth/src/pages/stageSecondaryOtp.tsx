import { renderLightDom } from "../render"

declare global {
	namespace JSX {
		interface IntrinsicElements {
			"x-stage-secondary-otp": {
				prompt?: string
				errorMsg?: string
				loading?: boolean
				"onsubmit-secondary-otp"?: (e: CustomEvent<{ otp: string }>) => void
				"onback-password"?: (e: CustomEvent) => void
			}
		}
	}
}

class StageSecondaryOtp extends HTMLElement {
	private _prompt = ""
	private _errorMsg = ""
	private _loading = false

	get prompt() {
		return this._prompt
	}

	set prompt(value: string | undefined) {
		this._prompt = value ?? ""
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

	get loading() {
		return this._loading
	}

	set loading(value: boolean | undefined) {
		this._loading = Boolean(value)
		if (this.isConnected) {
			this.render()
		}
	}

	connectedCallback() {
		this.render()
	}

	formSubmit = (e: Event) => {
		e.preventDefault()
		if (this._loading) return
		const form = e.currentTarget as HTMLFormElement
		const formData = new FormData(form)
		const otp = ((formData.get("secondary-otp") as string) ?? "").trim()
		this.dispatchEvent(
			new CustomEvent("submit-secondary-otp", {
				bubbles: true,
				composed: true,
				detail: { otp },
			}),
		)
	}

	backToPassword = () => {
		if (this._loading) return
		this.dispatchEvent(
			new CustomEvent("back-password", {
				bubbles: true,
				composed: true,
			}),
		)
	}

	render = () => {
		const description = this._prompt || "服务器要求当前登录进行短信验证。"

		const content = (
			<form class="flex flex-col gap-8" onsubmit={this.formSubmit}>
				<h1 class="text-2xl font-bold">额外安全验证</h1>
				<p>{description}</p>
				<div class="w-full flex flex-col gap-3">
					<label class="sr-only" for="secondary-otp-stage-input">
						短信验证码
					</label>
					<input
						class="
							border border-2 border-gray rounded-lg dark:border-gray-600
							focus:border-emerald-500 p-2
							font-mono tracking-widest uppercase
							bg-transparent
							focus:outline-none
							disabled:opacity-60
						"
						placeholder="短信验证码"
						id="secondary-otp-stage-input"
						name="secondary-otp"
						type="text"
						autocomplete="one-time-code"
						autocapitalize="characters"
						spellcheck={false}
						maxLength={6}
						disabled={this._loading}
						autofocus
						required
					/>
					{this._errorMsg ? (
						<div
							role="alert"
							class="flex items-start gap-2 rounded-lg border border-red-300 bg-red-50 p-3 text-sm text-red-600 dark:border-red-800 dark:bg-red-950/40 dark:text-red-400"
						>
							<i class="ri-error-warning-line text-lg leading-5 shrink-0" />
							<span>{this._errorMsg}</span>
						</div>
					) : null}
				</div>

				<div class="flex items-center justify-between">
					<button
						type="button"
						class="text-emerald-500 disabled:opacity-50"
						disabled={this._loading}
						onclick={this.backToPassword}
					>
						重新输入密码
					</button>
					<button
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
						type="submit"
						disabled={this._loading}
					>
						<div class="flex items-center justify-center">
							{this._loading ? (
								<i class="ri-loader-3-line animate-spin" />
							) : (
								<i class="ri-check-line" />
							)}
						</div>
					</button>
				</div>
			</form>
		)
		renderLightDom(this, content)
	}
}

customElements.define("x-stage-secondary-otp", StageSecondaryOtp)
