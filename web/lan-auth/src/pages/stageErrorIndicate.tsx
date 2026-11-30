import { applyDiff } from "webjsx"

declare global {
	namespace JSX {
		interface IntrinsicElements {
			"x-stage-error-indicate": {
				errorMsg?: string
			}
		}
	}
}

class StageErrorIndicateComp extends HTMLElement {
	private _errorMsg = ""

	get errorMsg() {
		return this._errorMsg
	}

	set errorMsg(value: string) {
		this._errorMsg = value ?? ""
		if (this.isConnected) {
			this.render()
		}
	}

	connectedCallback() {
		this.render()
	}

	render = () => {
		const content = <div class="flex flex-col gap-8">
			<h1 class="text-2xl font-bold">出了点问题</h1>
			<i class="ri-error-warning-line text-6xl text-red-500" />
			<p>{this._errorMsg ? `登录过程中出现了一些问题：${this._errorMsg}。` : "一个未知的错误打断了登录流程。"}</p>
			<p>你可以返回重试一次登录。</p>
		</div>
		applyDiff(this, content)
	}
}

customElements.define("x-stage-error-indicate", StageErrorIndicateComp)
