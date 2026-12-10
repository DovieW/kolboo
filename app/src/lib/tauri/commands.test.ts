import { beforeEach, describe, expect, vi } from "vitest";
import { itWithImportTimeout } from "../testTimeouts";

const invokeMock = vi.fn();
const startDraggingMock = vi.fn();
const getCurrentWindowMock = vi.fn(() => ({
	startDragging: startDraggingMock,
}));

const emitTypedMock = vi.fn();
const listenTypedMock = vi.fn(
	async (_name: string, handler: (payload: unknown) => void) => {
		handler(null);
		return () => {
			// no-op
		};
	},
);

vi.mock("@tauri-apps/api/core", () => ({
	invoke: invokeMock,
}));

vi.mock("@tauri-apps/api/window", () => ({
	getCurrentWindow: getCurrentWindowMock,
}));

vi.mock("./events", () => ({
	emitTyped: emitTypedMock,
	listenTyped: listenTypedMock,
}));

describe("tauri command wrappers", () => {
	itWithImportTimeout("reads desktop shortcut assignments and opens desktop configuration", async () => {
		const { tauriAPI } = await import("./commands");
		const assignments = { show: "F3", toggle: null };
		invokeMock.mockResolvedValueOnce(assignments).mockResolvedValueOnce(true);
		await expect(tauriAPI.getDesktopShortcutAssignments()).resolves.toEqual(assignments);
		await expect(tauriAPI.openDesktopShortcutSettings()).resolves.toBe(true);
		expect(invokeMock).toHaveBeenCalledWith("get_desktop_shortcut_assignments");
		expect(invokeMock).toHaveBeenCalledWith("open_desktop_shortcut_settings");
	});
	itWithImportTimeout(
		"cancels only the requested Quick Ask session",
		async () => {
			const { tauriAPI } = await import("./commands");
			invokeMock.mockResolvedValue(undefined);
			await tauriAPI.cancelQuickAsk("request-one");
			expect(invokeMock).toHaveBeenCalledWith("cancel_quick_ask", {
				requestId: "request-one",
			});
			await tauriAPI.cancelQuickAsk("request-one", true);
			expect(invokeMock).toHaveBeenLastCalledWith("cancel_quick_ask", {
				requestId: "request-one",
				dismiss: true,
			});
		},
	);
    itWithImportTimeout("preserves action, source and preset context through completion and prompt-tool IPC",async()=>{
        const {llmAPI,configAPI}=await import("./commands");
        const selection={source:"byok" as const,provider_id:"custom_text",model_id:"raw/model"};
        await llmAPI.complete({provider:"custom_text",model:"raw/model",action:"quick_ask",profileId:"p",modelSelection:selection,systemPrompt:"sys",userPrompt:"user"});
        expect(invokeMock).toHaveBeenCalledWith("llm_complete",{args:expect.objectContaining({action:"quick_ask",profileId:"p",modelSelection:selection,model:"raw/model"})});
        await llmAPI.iterateRewritePrompt({profileId:"p",presetId:"q",mode:"new",transcript:"",problemOutput:"Synthetic goal",currentPrompt:"Synthetic prompt"});
        expect(invokeMock).toHaveBeenCalledWith("iterate_rewrite_prompt",expect.objectContaining({profileId:"p",presetId:"q"}));
        await llmAPI.testRewriteWithPrompt({profileId:"p",presetId:"q",transcript:"Synthetic input",prompt:"Synthetic prompt"});
        expect(invokeMock).toHaveBeenCalledWith("test_rewrite_with_prompt",{profileId:"p",presetId:"q",transcript:"Synthetic input",prompt:"Synthetic prompt"});
        await llmAPI.iterateRewritePrompt({transcript:"Synthetic",problemOutput:"Synthetic",currentPrompt:"Synthetic"});
        await llmAPI.testRewriteWithPrompt({transcript:"Synthetic",prompt:"Synthetic"});
        expect(invokeMock).toHaveBeenCalledWith("test_rewrite_with_prompt",{profileId:null,transcript:"Synthetic",prompt:"Synthetic"});
        await configAPI.getAvailableProviders(true);
        await configAPI.getAvailableProviders();
        expect(invokeMock).toHaveBeenCalledWith("get_available_providers",{includeUnconfigured:true});
        expect(invokeMock).toHaveBeenCalledWith("get_available_providers");
    });
    itWithImportTimeout("email-code IPC preserves arguments and returns the hydrated state without sending them to telemetry", async () => {
        const { licenseAPI } = await import("./commands");
        const state = { tier: "community", status: "active" };
        invokeMock.mockResolvedValue(state);
        await licenseAPI.requestEmailCode("person@example.test");
        expect(await licenseAPI.verifyEmailCode("person@example.test", "123456")).toEqual(state);
        await licenseAPI.cancelLogin();
        expect(invokeMock).toHaveBeenCalledWith("license_request_email_code", { email: "person@example.test" });
        expect(invokeMock).toHaveBeenCalledWith("license_verify_email_code", { email: "person@example.test", code: "123456" });
        expect(invokeMock).toHaveBeenCalledWith("license_cancel_login");
    });
	itWithImportTimeout(
		"file import and recovery preserve completion and cleanup outcomes",
		async () => {
			const { recordingControlsAPI } = await import("./commands");
			const result = {
				transcription_complete: true,
				recovery_id: "fixture-recovery",
				message: "Cleanup needs attention",
			};
			const preferences = { mode: "dictation" as const, meeting_model: null };
			invokeMock.mockResolvedValue(result);
			await expect(
				recordingControlsAPI.importFile("fixture.wav", preferences),
			).resolves.toEqual(result);
			await expect(
				recordingControlsAPI.recover("fixture-recovery"),
			).resolves.toEqual(result);
			expect(invokeMock.mock.calls).toEqual([
				["recording_import_file", { path: "fixture.wav", preferences }],
				["recording_recover", { id: "fixture-recovery" }],
			]);
		},
	);
	itWithImportTimeout(
		"home controls use the existing recording pipeline without text injection",
		async () => {
			const { recordingControlsAPI } = await import("./commands");
			await recordingControlsAPI.getState();
			await recordingControlsAPI.start();
			await recordingControlsAPI.stop();
			await recordingControlsAPI.cancel();
			await recordingControlsAPI.setPaused(true);
			await recordingControlsAPI.setPaused(false);
			await recordingControlsAPI.getPaused();
			expect(invokeMock.mock.calls).toEqual([
				["pipeline_get_state"],
				[
					"pipeline_start_recording",
					{ historyOnly: true, computerAudio: false },
				],
				["pipeline_stop_and_transcribe"],
				["pipeline_cancel"],
				["pipeline_set_recording_paused", { paused: true }],
				["pipeline_set_recording_paused", { paused: false }],
				["pipeline_get_recording_paused"],
			]);
		},
	);
	beforeEach(() => {
		invokeMock.mockReset();
		invokeMock.mockResolvedValue(undefined);
		startDraggingMock.mockClear();
		getCurrentWindowMock.mockClear();
		emitTypedMock.mockClear();
		listenTypedMock.mockClear();
	});

	itWithImportTimeout(
		"audio device wrappers call the backend commands with typed params",
		async () => {
			const { tauriAPI } = await import("./commands");

			await tauriAPI.listAudioInputDevicesV2();
			await tauriAPI.getDefaultAudioInputDeviceName();
			await tauriAPI.startMicTestMeter("mic:v1:abc:0");
			await tauriAPI.stopMicTestMeter();

			expect(invokeMock).toHaveBeenNthCalledWith(
				1,
				"list_audio_input_devices_v2",
			);
			expect(invokeMock).toHaveBeenNthCalledWith(
				2,
				"get_default_audio_input_device_name",
			);
			expect(invokeMock).toHaveBeenNthCalledWith(3, "mic_test_start_meter", {
				args: { inputDeviceId: "mic:v1:abc:0" },
			});
			expect(invokeMock).toHaveBeenNthCalledWith(4, "mic_test_stop_meter");
		},
	);

	itWithImportTimeout(
		"typeText returns success false when invoke fails",
		async () => {
			invokeMock.mockRejectedValueOnce(new Error("boom"));
			const { tauriAPI } = await import("./commands");

			const result = await tauriAPI.typeText("hi");

			expect(result.success).toBe(false);
			expect(result.error).toContain("boom");
			expect(invokeMock).toHaveBeenCalledWith("type_text", { text: "hi" });
		},
	);

	itWithImportTimeout("getCostSummary maps kind=all to undefined", async () => {
		const { tauriAPI } = await import("./commands");

		await tauriAPI.getCostSummary({ timeframe: "7d", kind: "all" });

		expect(invokeMock).toHaveBeenCalledWith("get_cost_summary_v2", {
			params: {
				timeframe: "7d",
				kind: undefined,
				sttModelKeys: undefined,
				llmModelKeys: undefined,
				excludeFreeTier: undefined,
			},
		});
	});

	itWithImportTimeout(
		"normalizes missing secret values and optional microphone identifiers",
		async () => {
			invokeMock
				.mockResolvedValueOnce(undefined)
				.mockResolvedValueOnce(undefined);
			const { tauriAPI } = await import("./commands");

			await expect(tauriAPI.getApiKey("openai_api_key")).resolves.toBeNull();
			await tauriAPI.startMicTestMeter();

			expect(invokeMock).toHaveBeenNthCalledWith(1, "secrets_get_api_key", {
				storeKey: "openai_api_key",
			});
			expect(invokeMock).toHaveBeenNthCalledWith(2, "mic_test_start_meter", {
				args: { inputDeviceId: null },
			});
		},
	);

	itWithImportTimeout(
		"getCostByProvider maps kind=all to undefined",
		async () => {
			const { tauriAPI } = await import("./commands");

			await tauriAPI.getCostByProvider({ timeframe: "24h", kind: "all" });

			expect(invokeMock).toHaveBeenCalledWith("get_cost_by_provider_v2", {
				params: {
					timeframe: "24h",
					kind: undefined,
					sttModelKeys: undefined,
					llmModelKeys: undefined,
					excludeFreeTier: undefined,
				},
			});
		},
	);

	itWithImportTimeout(
		"listOpenWindows includes includeTitles when requested",
		async () => {
			const { tauriAPI } = await import("./commands");

			await tauriAPI.listOpenWindows({ includeTitles: true });
			await tauriAPI.listOpenWindows();

			expect(invokeMock).toHaveBeenNthCalledWith(1, "list_open_windows", {
				includeTitles: true,
			});
			expect(invokeMock).toHaveBeenNthCalledWith(2, "list_open_windows");
		},
	);

	itWithImportTimeout("startDragging uses the current window API", async () => {
		const { tauriAPI } = await import("./commands");

		await tauriAPI.startDragging();

		expect(getCurrentWindowMock).toHaveBeenCalled();
		expect(startDraggingMock).toHaveBeenCalled();
	});

	itWithImportTimeout(
		"emitSettingsChanged forwards payload to emitTyped",
		async () => {
			const { tauriAPI } = await import("./commands");

			await tauriAPI.emitSettingsChanged({ accent_color: "#ffffff" });

			expect(emitTypedMock).toHaveBeenCalledWith("settings-changed", {
				accent_color: "#ffffff",
			});
		},
	);

	itWithImportTimeout(
		"setApiKey syncs runtime config and emits one settings-changed event",
		async () => {
			const { tauriAPI } = await import("./commands");

			await tauriAPI.setApiKey("groq_api_key", "secret");

			expect(invokeMock).toHaveBeenCalledWith("secrets_set_api_key", {
				storeKey: "groq_api_key",
				apiKey: "secret",
			});
			expect(invokeMock).toHaveBeenCalledWith("sync_pipeline_config");
			expect(emitTypedMock).toHaveBeenCalledTimes(1);
			expect(emitTypedMock).toHaveBeenCalledWith("settings-changed", {
				api_keys_changed: true,
			});
		},
	);

	itWithImportTimeout(
		"clearApiKey uses the same runtime sync policy as setApiKey",
		async () => {
			const { tauriAPI } = await import("./commands");

			await tauriAPI.clearApiKey("ocr_api_key");

			expect(invokeMock).toHaveBeenCalledWith("secrets_clear_api_key", {
				storeKey: "ocr_api_key",
			});
			expect(invokeMock).toHaveBeenCalledWith("sync_pipeline_config");
			expect(emitTypedMock).toHaveBeenCalledTimes(1);
			expect(emitTypedMock).toHaveBeenCalledWith("settings-changed", {
				api_keys_changed: true,
			});
		},
	);

	itWithImportTimeout(
		"onSettingsChanged normalizes null payloads",
		async () => {
			const { tauriAPI } = await import("./commands");
			const handler = vi.fn();

			await tauriAPI.onSettingsChanged(handler);

			expect(listenTypedMock).toHaveBeenCalledWith(
				"settings-changed",
				expect.any(Function),
			);
			expect(handler).toHaveBeenCalledWith({});
		},
	);

	itWithImportTimeout(
		"cacheRouterEmbeddings defaults forceRefresh to null",
		async () => {
			const { tauriAPI } = await import("./commands");

			await tauriAPI.cacheRouterEmbeddings({ profileId: "profile-1" });

			expect(invokeMock).toHaveBeenCalledWith("cache_router_embeddings", {
				profileId: "profile-1",
				forceRefresh: null,
			});
		},
	);

	itWithImportTimeout(
		"llmAPI.complete maps optional args and nulls",
		async () => {
			const { llmAPI } = await import("./commands");

			await llmAPI.complete({
				provider: "openai",
				model: null,
				systemPrompt: "sys",
				userPrompt: "user",
				openAiReasoningEffort: "low",
				geminiThinkingBudget: null,
				geminiThinkingLevel: null,
				anthropicThinkingBudget: null,
			});

			expect(invokeMock).toHaveBeenCalledWith("llm_complete", {
				args: {
					provider: "openai",
					model: null,
					openAiReasoningEffort: "low",
					geminiThinkingBudget: null,
					geminiThinkingLevel: null,
					anthropicThinkingBudget: null,
					systemPrompt: "sys",
					userPrompt: "user",
				},
			});
		},
	);

	itWithImportTimeout(
		"sttAPI.testTranscribeLastAudio passes profileId mapping",
		async () => {
			const { sttAPI } = await import("./commands");

			await sttAPI.testTranscribeLastAudio({ profileId: null });

			expect(invokeMock).toHaveBeenCalledWith(
				"pipeline_test_transcribe_last_audio",
				{ profileId: null },
			);
		},
	);

	itWithImportTimeout(
		"getRecordingAssetUrl returns a scoped stream URL for an existing recording",
		async () => {
			invokeMock.mockResolvedValueOnce("http://127.0.0.1:1234/token/req-1");
			const { recordingsAPI } = await import("./commands");

			const url = await recordingsAPI.getRecordingAssetUrl({
				requestId: "req-1",
			});

			expect(invokeMock).toHaveBeenCalledWith("recording_get_playback_url", {
				requestId: "req-1",
			});
			expect(url).toBe("http://127.0.0.1:1234/token/req-1");
		},
	);

	itWithImportTimeout(
		"getRecordingAssetUrl returns null when no recording exists",
		async () => {
			invokeMock.mockResolvedValueOnce(null);
			const { recordingsAPI } = await import("./commands");

			const url = await recordingsAPI.getRecordingAssetUrl({
				requestId: "req-2",
			});

			expect(url).toBeNull();
		},
	);

	itWithImportTimeout(
		"configAPI.syncPipelineConfig invokes the backend",
		async () => {
			const { configAPI } = await import("./commands");

			await configAPI.syncPipelineConfig();

			expect(invokeMock).toHaveBeenCalledWith("sync_pipeline_config");
		},
	);

	itWithImportTimeout("getPolicyState invokes policy command", async () => {
		const { tauriAPI } = await import("./commands");

		await tauriAPI.getPolicyState();

		expect(invokeMock).toHaveBeenCalledWith("policy_get_state");
	});

	itWithImportTimeout("syncPolicy invokes policy sync command", async () => {
		const { tauriAPI } = await import("./commands");

		await tauriAPI.syncPolicy({
			policyPack: { version: 1, constraints: { rewrite_llm_enabled: true } },
		});

		expect(invokeMock).toHaveBeenCalledWith("policy_sync", {
			request: {
				policyPack: { version: 1, constraints: { rewrite_llm_enabled: true } },
			},
		});
	});

	itWithImportTimeout(
		"policyAPI.syncPolicy invokes policy sync command",
		async () => {
			const { policyAPI } = await import("./commands");

			await policyAPI.syncPolicy();

			expect(invokeMock).toHaveBeenCalledWith("policy_sync", {
				request: null,
			});
		},
	);

	itWithImportTimeout(
		"exportPolicyDiagnostics invokes policy export command",
		async () => {
			const { policyAPI } = await import("./commands");

			await policyAPI.exportPolicyDiagnostics();

			expect(invokeMock).toHaveBeenCalledWith("policy_export_diagnostics");
		},
	);

	itWithImportTimeout(
		"logsAPI.sentryBackendSmokeTest invokes backend smoke command",
		async () => {
			const { logsAPI } = await import("./commands");

			await logsAPI.sentryBackendSmokeTest("settings-panel");

			expect(invokeMock).toHaveBeenCalledWith("sentry_backend_smoke_test", {
				surface: "settings-panel",
			});
		},
	);

	itWithImportTimeout("license wrappers invoke backend commands", async () => {
		invokeMock.mockImplementation(async (command: string) => {
			if (command === "license_sign_up") {
				return {
					confirmation_required: false,
					email: "new@example.com",
					state: {
						tier: "community",
						status: "active",
						user_id: "user_123",
						email: "new@example.com",
						org: null,
						expires_at: null,
						cached_at: "2026-01-01T00:00:00Z",
						last_validated_at: "2026-01-01T00:00:00Z",
						usage: {
							stt_seconds_used: 0,
							llm_tokens_used: 0,
							requests_today: 0,
						},
						limits: {
							stt_seconds_monthly: 0,
							llm_tokens_monthly: 0,
							requests_per_day: 0,
						},
						portal_available: false,
					},
				};
			}

			return undefined;
		});

		const { tauriAPI, licenseAPI } = await import("./commands");
		const transitionHandler = vi.fn();

		await tauriAPI.getLicenseState();
		await tauriAPI.startLicenseLogin({
			provider_hint: "enterprise",
			auth_provider: "google",
			email: "user@example.com",
			password: "password123",
		});
		await tauriAPI.signUpLicense({
			email: "new@example.com",
			password: "password123",
		});
		await tauriAPI.requestLicensePasswordReset("user@example.com");
		await tauriAPI.exchangeLicenseSession("upstream-token-123");
		await tauriAPI.logoutLicense();
		await tauriAPI.refreshLicenseEntitlement(true);
		await tauriAPI.getLicenseManagementUrl();

		await licenseAPI.getState();
		await licenseAPI.startLogin();
		await licenseAPI.signUp({
			email: "newer@example.com",
			password: "password456",
		});
		await licenseAPI.requestPasswordReset("newer@example.com");
		await licenseAPI.exchangeSession("upstream-token-456");
		await licenseAPI.onTransition(transitionHandler);

		expect(invokeMock).toHaveBeenCalledWith("license_get_state");
		expect(invokeMock).toHaveBeenCalledWith("license_start_login", {
			request: {
				provider_hint: "enterprise",
				auth_provider: "google",
				email: "user@example.com",
				password: "password123",
			},
		});
		expect(invokeMock).toHaveBeenCalledWith("license_sign_up", {
			request: {
				email: "new@example.com",
				password: "password123",
			},
		});
		expect(invokeMock).toHaveBeenCalledWith("license_request_password_reset", {
			email: "user@example.com",
		});
		expect(invokeMock).toHaveBeenCalledWith("license_logout");
		expect(invokeMock).toHaveBeenCalledWith("license_exchange_session", {
			request: {
				upstream_access_token: "upstream-token-123",
			},
		});
		expect(invokeMock).toHaveBeenCalledWith("license_refresh_entitlement", {
			simulateFailure: true,
		});
		expect(invokeMock).toHaveBeenCalledWith("license_get_management_url");
		expect(invokeMock).toHaveBeenCalledWith("license_start_login", {
			request: {
				provider_hint: null,
				auth_provider: null,
				email: null,
				password: null,
			},
		});
		expect(invokeMock).toHaveBeenCalledWith("license_sign_up", {
			request: {
				email: "newer@example.com",
				password: "password456",
			},
		});
		expect(invokeMock).toHaveBeenCalledWith("license_request_password_reset", {
			email: "newer@example.com",
		});
		expect(invokeMock).toHaveBeenCalledWith("license_exchange_session", {
			request: {
				upstream_access_token: "upstream-token-456",
			},
		});
		expect(listenTypedMock).toHaveBeenCalledWith(
			"settings-changed",
			expect.any(Function),
		);
		expect(transitionHandler).not.toHaveBeenCalled();
	});
});
