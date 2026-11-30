import { applyDiff } from "webjsx"

declare global {
	namespace JSX {
    interface IntrinsicElements {
			"x-stage-username-input": {}
		}
	}
}

class StageUsernameInput extends HTMLElement {
	connectedCallback() {
		this.render()
	}

	formSubmit = (e: Event) => {
		e.preventDefault()
		console.log(formData.entries())
	}

	render = () => {
		const content = (
			<form class="flex flex-col gap-4" onsubmit={this.formSubmit}>
				<h1 class="text-2xl font-bold">登录</h1>
				<p>使用盛趣通行证继续</p>
				<div class="w-full flex flex-col">
					<label class="sr-only" for="username-stage-form-login-name">登录名</label>
					<input
						class="border border-2 rounded active:border-cyan-500 p-2"
						placeholder="手机号或邮件地址"
						id="username-stage-form-login-name"
						name="login-name"
						type="text"
						autofocus
						required
					/>
				</div>

				<div class="flex items-center justify-between">
					<button class="text-cyan-500">创建盛趣通行证</button>
					<button class="rounded-full bg-cyan-500 px-4 py-2 text-white outline-2 outline-cyan-500 outline-offset-2" type="submit">继续</button>
				</div>
			</form>
		)
		applyDiff(this, content)
	}
}

customElements.define("x-stage-username-input", StageUsernameInput)
