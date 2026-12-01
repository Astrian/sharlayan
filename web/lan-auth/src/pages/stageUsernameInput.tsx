import { renderLightDom } from "../render"

declare global {
	namespace JSX {
		interface IntrinsicElements {
			"x-stage-username-input": {
				defaultUsername?: string
				loading?: boolean
				errorMsg?: string
				"onsubmit-username"?: (e: CustomEvent<{ username: string }>) => void
			}
		}
	}
}

class StageUsernameInput extends HTMLElement {
	private _defaultUsername = ""
	private _loading = false
	private _errorMsg = ""

	get defaultUsername() {
		return this._defaultUsername
	}

	set defaultUsername(value: string | undefined) {
		this._defaultUsername = value ?? ""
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

	formSubmit = (e: Event) => {
		e.preventDefault()
		if (this._loading) return
		const form = e.currentTarget as HTMLFormElement
		const formData = new FormData(form)
		const username = ((formData.get("login-name") as string) ?? "").trim()
		this.dispatchEvent(
			new CustomEvent("submit-username", {
				bubbles: true,
				composed: true,
				detail: { username },
			}),
		)
	}

	render = () => {
		const content = (
			<form class="flex flex-col gap-8" onsubmit={this.formSubmit}>
				<h1 class="text-2xl font-bold">登录</h1>
				<p>使用盛趣通行证继续</p>
				<div class="w-full flex flex-col gap-3">
					<label class="sr-only" for="username-stage-form-login-name">
						登录名
					</label>
					<input
						class="
							border border-2 border-gray rounded-lg dark:border-gray-600
							focus:border-emerald-500 p-2
							bg-transparent
							focus:outline-none
							disabled:opacity-60
						"
						placeholder="手机号、邮箱或个性账号"
						id="username-stage-form-login-name"
						name="login-name"
						type="text"
						autocomplete="username"
						autocapitalize="none"
						spellcheck={false}
						defaultValue={this._defaultUsername}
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

				{/* Fake password field to activate password manager extension */}
				<input
					class="w-0 h-0 pointer-events-none select-none"
					name="password"
					type="password"
					tabIndex={-1}
				/>

				<div class="flex items-center justify-between">
					<button type="button" class="text-emerald-500">
						创建盛趣通行证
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

customElements.define("x-stage-username-input", StageUsernameInput)
