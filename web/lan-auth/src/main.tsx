import {
	createAutoLanSession,
	isFatalLanError,
	type LanAuthError,
	type LanAuthSession,
	toLanAuthError,
} from "@sharlayan/lan-client"
import { applyDiff } from "webjsx"
import "@unocss/reset/tailwind.css"
import "virtual:uno.css"
import "remixicon/fonts/remixicon.css"
import "./style.css"
import "./pages/stageInitialConn"
import "./pages/stageUsernameInput"
import "./pages/stageDaoyuOneClick"
import "./pages/stagePasswordInput"
import "./pages/stageSecondaryOtp"
import "./pages/stageComplete"
import "./pages/stageErrorIndicate"
import "./components/topbar"
import "./components/bottombar"

type BottomBarElement = HTMLElement & {
	remainingSeconds?: number | null
	completed?: boolean
}

class App extends HTMLElement {
	// stage code:
	// 0 = initial verification (4-digit SAS)
	// 1 = login name input
	// 2 = daoyu one-click auth
	// 3 = password / dynamic code input
	// 4 = secondary OTP verification (static password login protection)
	// 5 = completed
	// -1 = session-level / fatal error indication
	private stage = 0
	private backHost: HTMLDivElement | null = null
	private stageHost: HTMLDivElement | null = null
	private bottomBarEl: BottomBarElement | null = null

	private session: LanAuthSession | null = null
	private sasCode = ""
	private ttlSeconds: number | null = null
	private username = ""
	private pushSerialNum = ""
	private passwordNotice = ""
	private secondaryPrompt = ""

	private submitting = false
	// Tier-1 inline recoverable error shown inside the active form stage
	private stepError = ""
	// Tier-2 fatal / page-level error shown on stage -1
	private fatalErrorMsg = ""
	private canRetryFatal = false
	private retryTargetStage = 1
	private backAvailable = false

	connectedCallback() {
		const shell = (
			<div class="min-h-screen w-screen flex flex-col">
				<x-topbar />

				{/* back button */}
				<div
					class="px-4 h-16 flex items-center"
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
				<x-bottombar
					ref={(el: Node | null) => {
						this.bottomBarEl = el as BottomBarElement | null
					}}
				/>
			</div>
		)

		applyDiff(this, shell)
		this.syncBottomBar()
		this.renderBackButton()
		this.renderStage()
		void this.bootstrapSession()
	}

	disconnectedCallback() {
		this.session?.dispose()
		this.session = null
	}

	bootstrapSession = async () => {
		try {
			const session = createAutoLanSession({
				allowDevMock: import.meta.env.DEV,
			})
			this.session = session

			session.onTtlChange((remaining) => {
				this.ttlSeconds = remaining
				this.syncBottomBar()
			})
			session.onFatalError((err) => {
				if (this.stage !== 5) {
					this.enterErrorStage(err)
				}
			})

			const summary = await session.connect()
			this.sasCode = summary.sasCode
			this.ttlSeconds = summary.ttlSeconds
			this.syncBottomBar()
			this.renderStage()
		} catch (err) {
			this.enterErrorStage(toLanAuthError(err, "无法建立局域网加密连接"))
		}
	}

	syncBottomBar = () => {
		if (!this.bottomBarEl) return
		this.bottomBarEl.remainingSeconds = this.ttlSeconds
		this.bottomBarEl.completed = this.stage === 5 || this.stage === -1
	}

	// unified stage change method
	changeStage = (stageNum: number) => {
		if (stageNum !== -1 && stageNum !== 0 && stageNum !== 5) {
			this.retryTargetStage = stageNum
		}
		this.stage = stageNum
		this.stepError = ""
		this.updateBackAvailability()
		this.syncBottomBar()
		this.renderBackButton()
		this.renderStage()
	}

	updateBackAvailability = () => {
		if (this.submitting) {
			this.backAvailable = false
			return
		}
		if (this.stage === 2 || this.stage === 3 || this.stage === 4) {
			this.backAvailable = true
			return
		}
		if (this.stage === -1) {
			this.backAvailable = this.canRetryFatal
			return
		}
		this.backAvailable = false
	}

	setSubmitting = (busy: boolean) => {
		this.submitting = busy
		this.updateBackAvailability()
		this.renderBackButton()
		this.renderStage()
	}

	/**
	 * Error tiering router:
	 * - Fatal session/crypto/pinning/timeout errors -> Stage -1 (`x-stage-error-indicate`)
	 * - Recoverable validation/credential/transient errors -> Inline alert inside current stage
	 */
	handleStepError = (err: unknown) => {
		const typed = toLanAuthError(err)
		if (isFatalLanError(typed)) {
			this.enterErrorStage(typed)
			return
		}
		this.stepError = typed.message
		this.setSubmitting(false)
	}

	enterErrorStage = (err: LanAuthError) => {
		this.submitting = false
		this.fatalErrorMsg = err.message
		this.canRetryFatal = err.canRetry
		this.stage = -1
		this.updateBackAvailability()
		this.syncBottomBar()
		this.renderBackButton()
		this.renderStage()
	}

	handleBack = () => {
		if (this.submitting) return
		if (this.stage === 2) {
			this.session?.stopPushPolling()
			void this.session?.cancelPush().catch(() => {})
			this.changeStage(1)
			return
		}
		if (this.stage === 3) {
			this.passwordNotice = ""
			this.changeStage(1)
			return
		}
		if (this.stage === 4) {
			this.changeStage(3)
			return
		}
		if (this.stage === -1 && this.canRetryFatal) {
			this.changeStage(this.retryTargetStage)
		}
	}

	sasConfirm = async () => {
		if (!this.session || this.submitting) return
		this.stepError = ""
		this.setSubmitting(true)
		try {
			await this.session.confirmSas()
			this.submitting = false
			this.changeStage(1)
		} catch (err) {
			this.handleStepError(err)
		}
	}

	usernameSubmit = async (username: string) => {
		if (!this.session || this.submitting) return
		this.username = username
		this.passwordNotice = ""
		this.stepError = ""
		this.setSubmitting(true)

		try {
			const outcome = await this.session.submitAccount(username)
			this.submitting = false

			if (outcome.kind === "push_sent") {
				this.pushSerialNum = outcome.serialNum
				this.changeStage(2)
				this.session.startPushPolling({
					onAuthenticated: () => {
						this.changeStage(5)
					},
					onFallbackPassword: (_masked, reason) => {
						this.passwordNotice = reason
						this.changeStage(3)
					},
					onFatalError: (err) => {
						this.enterErrorStage(err)
					},
				})
				return
			}

			this.passwordNotice = outcome.reason
			this.changeStage(3)
		} catch (err) {
			this.handleStepError(err)
		}
	}

	switchToPasswordFromPush = async () => {
		if (!this.session || this.submitting) return
		this.setSubmitting(true)
		try {
			const res = await this.session.cancelPush()
			this.passwordNotice = res.reason
			this.submitting = false
			this.changeStage(3)
		} catch (err) {
			if (isFatalLanError(err)) {
				this.enterErrorStage(toLanAuthError(err))
				return
			}
			this.submitting = false
			this.changeStage(3)
		}
	}

	passwordSubmit = async (password: string) => {
		if (!this.session || this.submitting) return
		this.stepError = ""
		this.setSubmitting(true)

		try {
			const outcome = await this.session.submitPrimaryCredential(password)
			this.submitting = false

			if (outcome.kind === "authenticated") {
				this.changeStage(5)
				return
			}

			this.secondaryPrompt = outcome.prompt
			this.changeStage(4)
		} catch (err) {
			this.handleStepError(err)
		}
	}

	secondaryOtpSubmit = async (otp: string) => {
		if (!this.session || this.submitting) return
		this.stepError = ""
		this.setSubmitting(true)

		try {
			await this.session.submitSecondaryOtp(otp)
			this.submitting = false
			this.changeStage(5)
		} catch (err) {
			this.handleStepError(err)
		}
	}

	renderBackButton = () => {
		if (!this.backHost) return

		if (!this.backAvailable) {
			applyDiff(this.backHost, [])
			return
		}

		applyDiff(
			this.backHost,
			<button
				type="button"
				aria-label="返回上一步"
				class="flex justify-center items-center"
				onclick={this.handleBack}
			>
				<i class="ri-arrow-left-line text-2xl" />
			</button>,
		)
	}

	renderStage = () => {
		if (!this.stageHost) return

		let stageNode: JSX.Element
		switch (this.stage) {
			case 0:
				stageNode = (
					<x-stage-initial-conn
						sasCode={this.sasCode}
						loading={this.submitting}
						errorMsg={this.stepError}
						onconfirmed={this.sasConfirm}
					/>
				)
				break
			case 1:
				stageNode = (
					<x-stage-username-input
						defaultUsername={this.username}
						loading={this.submitting}
						errorMsg={this.stepError}
						onsubmit-username={(e: CustomEvent<{ username: string }>) =>
							this.usernameSubmit(e.detail.username)
						}
					/>
				)
				break
			case 2:
				stageNode = (
					<x-stage-daoyu-one-click
						serialNum={this.pushSerialNum}
						switching={this.submitting}
						onswitch-password={this.switchToPasswordFromPush}
					/>
				)
				break
			case 3:
				stageNode = (
					<x-stage-password-input
						username={this.username}
						noticeMsg={this.passwordNotice}
						errorMsg={this.stepError}
						loading={this.submitting}
						onsubmit-password={(e: CustomEvent<{ password: string }>) =>
							this.passwordSubmit(e.detail.password)
						}
					/>
				)
				break
			case 4:
				stageNode = (
					<x-stage-secondary-otp
						prompt={this.secondaryPrompt}
						errorMsg={this.stepError}
						loading={this.submitting}
						onsubmit-secondary-otp={(e: CustomEvent<{ otp: string }>) =>
							this.secondaryOtpSubmit(e.detail.otp)
						}
						onback-password={() => this.changeStage(3)}
					/>
				)
				break
			case 5:
				stageNode = <x-stage-complete />
				break
			default:
				stageNode = (
					<x-stage-error-indicate
						errorMsg={this.fatalErrorMsg}
						canRetry={this.canRetryFatal}
					/>
				)
				break
		}

		applyDiff(this.stageHost, stageNode)
	}
}

customElements.define("x-app", App)
