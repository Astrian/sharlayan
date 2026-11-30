import { applyDiff } from "webjsx"

declare global {
	namespace JSX {
		interface IntrinsicElements {
			"x-stage-username-input": {
				"onsubmit-username"?: (e: CustomEvent<{ username: string }>) => void
			}
		}
	}
}

class StageUsernameInput extends HTMLElement {
	connectedCallback() {
		this.render()
	}

	formSubmit = (e: Event) => {
		e.preventDefault()
		// extract username from form
		const form = e.currentTarget as HTMLFormElement
		const formData = new FormData(form)
		const username = formData.get("login-name") as string
		this.dispatchEvent(new CustomEvent("submit-username", { bubbles: true, composed: true, detail: { username } }))
		// TODO: loading state for sending username to handheld host
	}

	render = () => {
		const content = (
			<form class="flex flex-col gap-8" onsubmit={this.formSubmit}>
				<h1 class="text-2xl font-bold">登录</h1>
				<p>使用盛趣通行证继续</p>
				<div class="w-full flex flex-col">
					<label class="sr-only" for="username-stage-form-login-name">登录名</label>
					<input
						class="
							border border-2 border-gray rounded-lg dark:border-gray-600
							focus:border-emerald-500 p-2
							bg-transparent
							focus:outline-none
						"
						placeholder="手机号、邮箱或个性账号"
						id="username-stage-form-login-name"
						name="login-name"
						type="text"
						autofocus
						required
					/>
				</div>

				{/* Fake password field to activate password manager extension */}
				<input
					class="w-0 h-0 pointer-events-none select-none"
					name="password"
					type="password"
					tabindex="-1"
					aria-hidden="true"
				/>

				<div class="flex items-center justify-between">
					<button class="text-emerald-500">创建盛趣通行证</button>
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
						type="submit"
					>
						<i class="ri-arrow-right-line" />
					</button>
				</div>
			</form>
		)
		applyDiff(this, content)
	}
}

customElements.define("x-stage-username-input", StageUsernameInput)
