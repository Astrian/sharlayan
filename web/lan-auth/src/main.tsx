import { applyDiff } from "webjsx"
import "@unocss/reset/tailwind.css"
import "virtual:uno.css"
import 'remixicon/fonts/remixicon.css'
import "./style.css"
import "./pages/stageInitialConn"
import "./pages/stageUsernameInput"
import "./pages/stageDaoyuOneClick"
import "./pages/stagePasswordInput"
import "./pages/stageComplete"
import "./pages/stageErrorIndicate"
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
	private stage = -1 // debugging purpose, reset to 0 before shipping.
	private backHost: HTMLDivElement | null = null
	private stageHost: HTMLDivElement | null = null
	private username = ""
	private backAvailable = true

	connectedCallback() {
		const shell = (
			<div class="min-h-screen w-screen flex flex-col">
				<x-topbar />

				{/* back button */}
				<div
					class="px-4 h-16"
					ref={(el: Node | null) => {
						this.backHost = el as HTMLDivElement | null
					}}
				/>

				<div
					class="p-4 pt-0 flex-1"
					ref={(el: Node | null) => {
						this.stageHost = el as HTMLDivElement | null
					}}
				/>
				<x-bottombar />
			</div>
		)

		applyDiff(this, shell)
		this.renderBackButton()
		this.renderStage()
	}

	// unified stage change method
	changeStage = (stage_num: number) => {
		this.stage = stage_num
		this.backAvailable = stage_num === 2 || stage_num === 3 || stage_num === -1
		this.renderBackButton()
		this.renderStage()
	}

	// handle username submit event from stage 2
	usernameSubmit = (username: string) => {
		// store username
		this.username = username
		// TODO: loading state for sending username to handheld host
		this.changeStage(2)
	}

	passwordSubmit = (password: string) => {
		// TODO: loading state for sending password to handheld host
		this.changeStage(4)
	}

	renderBackButton = () => {
		if (!this.backHost) return

		const backContent = this.backAvailable ? (
			<button class="flex justify-center items-center">
				<i class="ri-arrow-left-line text-2xl" />
			</button>
		) : (
			<></>
		)

		applyDiff(this.backHost, backContent)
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
						<x-stage-username-input onsubmit-username={(e: CustomEvent<{ username: string }>) => this.usernameSubmit(e.detail.username)} />
					) : (
						<></>
					)
				}
				{
					/* 3rd stage - daoyu one-click auth */
					this.stage === 2 ? (
						<x-stage-daoyu-one-click />
					) : (
						<></>
					)
				}
				{
					/* 4th stage - password input */
					this.stage === 3 ? (
						<x-stage-password-input onsubmit-password={(e: CustomEvent<{ password: string }>) => this.passwordSubmit(e.detail.password)} />
					) : (
						<></>
					)
				}
				{
					/* 5th stage - completed */
					this.stage === 4 ? (
						<x-stage-complete />
					) : (
						<></>
					)
				}
				{
					/* 6th stage - error indicate */
					this.stage === -1 ? (
						<x-stage-error-indicate />
					) : (
						<></>
					)
				}
			</>
		)

		applyDiff(this.stageHost, stageContent)
	}
}

customElements.define("x-app", App)
