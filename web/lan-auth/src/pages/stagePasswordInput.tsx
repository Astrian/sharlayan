import { applyDiff } from "webjsx"

declare global {
	namespace JSX {
		interface IntrinsicElements {
			"x-stage-password-input": {
				"onsubmit-password"?: (e: CustomEvent<{ password: string }>) => void
			}
		}
	}
}

class StagePasswordInput extends HTMLElement {
	connectedCallback() {
		this.render()
	}

	formSubmit = (e: Event) => {
		e.preventDefault()
		// extract username from form
		const form = e.currentTarget as HTMLFormElement
		const formData = new FormData(form)
		const password = formData.get("password") as string
		this.dispatchEvent(new CustomEvent("submit-password", { bubbles: true, composed: true, detail: { password } }))
		// TODO: loading state for sending username to handheld host
	}

	render = () => {
		const content = (
			<form class="flex flex-col gap-8" onsubmit={this.formSubmit}>
				<h1 class="text-2xl font-bold">输入密码</h1>
				<div class="w-full flex flex-col">
					<label class="sr-only" for="password-stage-form-password">动态密码或静态密码</label>
					<input
						class="
							border border-2 border-gray rounded-lg dark:border-gray-600
							focus:border-emerald-500 p-2
							bg-transparent
							focus:outline-none
						"
						placeholder="动态密码或静态密码"
						id="password-stage-form-password"
						name="password"
						type="password"
						autofocus
						required
					/>
				</div>

				<div class="flex items-center justify-between">
					<button class="text-emerald-500">找回密码</button>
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

customElements.define("x-stage-password-input", StagePasswordInput)
