import { renderLightDom } from "../render"

declare global {
	namespace JSX {
		interface IntrinsicElements {
			"x-stage-password-input": {
				username?: string
				noticeMsg?: string
				errorMsg?: string
				loading?: boolean
				"onsubmit-password"?: (e: CustomEvent<{ password: string }>) => void
			}
		}
	}
}

class StagePasswordInput extends HTMLElement {
	private _username = ""
	private _noticeMsg = ""
	private _errorMsg = ""
	private _loading = false

	get username() {
		return this._username
	}

	set username(value: string | undefined) {
		this._username = value ?? ""
		if (this.isConnected) {
			this.render()
		}
	}

	get noticeMsg() {
		return this._noticeMsg
	}

	set noticeMsg(value: string | undefined) {
		this._noticeMsg = value ?? ""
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
		const password = (formData.get("password") as string) ?? ""
		this.dispatchEvent(
			new CustomEvent("submit-password", {
				bubbles: true,
				composed: true,
				detail: { password },
			}),
		)
	}

	render = () => {
		const content = (
			<form class="flex flex-col gap-8" onsubmit={this.formSubmit}>
				<h1 class="text-2xl font-bold">输入密码</h1>

				{this._noticeMsg && !this._errorMsg ? (
					<div class="flex items-start gap-2 rounded-lg border border-amber-300 bg-amber-50 p-3 text-sm text-amber-700 dark:border-amber-800 dark:bg-amber-950/40 dark:text-amber-300">
						<i class="ri-information-line text-lg leading-5 shrink-0" />
						<span>{this._noticeMsg}</span>
					</div>
				) : null}

				{/* Hidden username field so mobile password managers match the right account */}
				<input
					class="w-0 h-0 pointer-events-none select-none"
					name="username"
					type="text"
					autocomplete="username"
					tabIndex={-1}
					defaultValue={this._username}
				/>

				<div class="w-full flex flex-col gap-3">
					<label class="sr-only" for="password-stage-form-password">
						动态密码或静态密码
					</label>
					<input
						class="
							border border-2 border-gray rounded-lg dark:border-gray-600
							focus:border-emerald-500 p-2
							bg-transparent
							focus:outline-none
							disabled:opacity-60
						"
						placeholder="动态密码或静态密码"
						id="password-stage-form-password"
						name="password"
						type="password"
						autocomplete="current-password"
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
					<button type="button" class="text-emerald-500">
						找回密码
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
								<i class="ri-arrow-right-line" />
							)}
						</div>
					</button>
				</div>
			</form>
		)
		renderLightDom(this, content)
	}
}

customElements.define("x-stage-password-input", StagePasswordInput)
