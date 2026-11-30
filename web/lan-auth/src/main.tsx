import { applyDiff } from "webjsx"
import "@unocss/reset/tailwind.css"
import "virtual:uno.css"
import "./style.css"
import "./pages/stageInitialConn"
import "./pages/stageUsernameInput"
import "./components/topbar"
import "./components/bottombar"

class App extends HTMLElement {
	// stage code:
	// 0 = initial verification
	// 1 = login name input
	// 2 = daoyu one-click auth
	// 3 = password input
	// 4 = completed
	// -1 = error indication
	stage = 1
	private stageHost: HTMLDivElement | null = null

	connectedCallback() {
		const shell = (
			<div class="min-h-screen w-screen flex flex-col">
				<x-topbar />
				<div
					class="p-2 pt-0 flex-1"
					ref={(el: Node | null) => {
						this.stageHost = el as HTMLDivElement | null
					}}
				/>
				<x-bottombar />
			</div>
		)

		applyDiff(this, shell)
		this.renderStage()
	}

	changeStage = (stage_num: number) => {
		this.stage = stage_num
		this.renderStage()
	}

	renderStage = () => {
		if (!this.stageHost) return

		const stageContent = (
			<>
				{
					/* 1st stage - code confirm */
					this.stage === 0 ? (
						<x-stage-initial-conn onconfirmed={() => this.changeStage(1)} />
					) : (
						<></>
					)
				}
				{
					/* 2nd stage - username input */
					this.stage === 1 ? (
						<x-stage-username-input />
					) : <></>
				}
			</>
		)

		applyDiff(this.stageHost, stageContent)
	}
}

customElements.define("x-app", App)
