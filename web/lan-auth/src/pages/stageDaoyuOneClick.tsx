import { applyDiff } from "webjsx"

declare global {
	namespace JSX {
		interface IntrinsicElements {
			"x-stage-daoyu-one-click": {}
		}
	}
}

class StageDaoyuOneClickComp extends HTMLElement {

	connectedCallback() {
		this.render()
	}

	render = () => {
		const content = <div class="flex flex-col gap-8">
			<h1 class="text-2xl font-bold">一键登录</h1>
			<p>请从手机上找到「叨鱼」app 的对应登录请求，并确认登录。</p>
			<p>请确认登录请求中显示如下登录码：<br /><span class="font-semibold text-xl">12345</span></p>
			<div class="flex justify-between items-center">
				<button class="text-emerald-500">改为使用密码</button>
				<button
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
		applyDiff(this, content)
	}
}

customElements.define("x-stage-daoyu-one-click", StageDaoyuOneClickComp)
