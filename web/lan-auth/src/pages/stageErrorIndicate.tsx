import { renderLightDom } from "../render"

declare global {
	namespace JSX {
		interface IntrinsicElements {
			"x-stage-error-indicate": {
				errorMsg?: string
				canRetry?: boolean
			}
		}
	}
}

class StageErrorIndicateComp extends HTMLElement {
	private _errorMsg = ""
	private _canRetry = false

	get errorMsg() {
		return this._errorMsg
	}

	set errorMsg(value: string | undefined) {
		this._errorMsg = value ?? ""
		if (this.isConnected) {
			this.render()
		}
	}

	get canRetry() {
		return this._canRetry
	}

	set canRetry(value: boolean | undefined) {
		this._canRetry = Boolean(value)
		if (this.isConnected) {
			this.render()
		}
	}

	connectedCallback() {
		this.render()
	}

	render = () => {
		const content = (
			<div class="flex flex-col gap-8">
				<h1 class="text-2xl font-bold">出了点问题</h1>
				<i class="ri-error-warning-line text-6xl text-red-500" />
				<p>
					{this._errorMsg
						? `登录过程中出现了一些问题：${this._errorMsg}`
						: "一个未知的错误打断了登录流程。"}
				</p>
				<p class="text-gray">
					{this._canRetry
						? "你可以点击左上角返回重试一次登录。"
						: "请回到另一台设备上重新打开扫码登录界面再试。"}
				</p>
			</div>
		)
		renderLightDom(this, content)
	}
}

customElements.define("x-stage-error-indicate", StageErrorIndicateComp)
