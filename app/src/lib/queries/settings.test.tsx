// @vitest-environment happy-dom
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import {
	useDesktopShortcutAssignments,
	useUpdateModelSelection,
} from "./settings";

const mocks = vi.hoisted(() => ({ save: vi.fn(), readAssignments: vi.fn() }));
vi.mock("../tauri", () => ({
	tauriAPI: {
		updateModelSelection: mocks.save,
		getDesktopShortcutAssignments: mocks.readAssignments,
	},
	sttAPI: {},
	recordingsAPI: {},
	dataAPI: {},
	configAPI: {},
	logsAPI: {},
	llmAPI: {},
}));

it("reads new desktop assignments when the requested cards change", async () => {
	Reflect.set(globalThis, "IS_REACT_ACT_ENVIRONMENT", true);
	const root = createRoot(document.createElement("div"));
	const client = new QueryClient();
	const card = {
		id: "toggle",
		type: "toggle" as const,
		hotkey: { key: "F3", modifiers: [] },
	};
	const first = [card];
	const changed = [{ ...card, hotkey: { key: "F8", modifiers: [] } }];
	function Reader({ cards }: { cards?: typeof first }) {
		useDesktopShortcutAssignments(cards);
		return null;
	}
	const render = (cards?: typeof first) =>
		act(async () =>
			root.render(
				<QueryClientProvider client={client}>
					<Reader cards={cards} />
				</QueryClientProvider>,
			),
		);
	try {
		mocks.readAssignments
			.mockResolvedValueOnce({ toggle: null })
			.mockResolvedValueOnce({ toggle: "F8" });
		await render();
		expect(mocks.readAssignments).not.toHaveBeenCalled();
		await render(first);
		expect(client.getQueryData(["desktopShortcutAssignments", first])).toEqual({
			toggle: null,
		});
		await render(changed);
		expect(
			client.getQueryData(["desktopShortcutAssignments", changed]),
		).toEqual({ toggle: "F8" });
	} finally {
		await act(async () => root.unmount());
		client.clear();
	}
});

it("refreshes saved model state after success or a failed runtime activation, without rolling back another window", async () => {
	Reflect.set(globalThis, "IS_REACT_ACT_ENVIRONMENT", true);
	const root = createRoot(document.createElement("div"));
	const client = new QueryClient({
		defaultOptions: { mutations: { retry: false } },
	});
	const invalidate = vi.spyOn(client, "invalidateQueries");
	let mutation!: ReturnType<typeof useUpdateModelSelection>;
	function Reader() {
		mutation = useUpdateModelSelection();
		return null;
	}
	const selection = {
		source: "byok" as const,
		provider_id: "ollama",
		model_id: "raw-id",
	};
	const scope = { profileId: "p", presetId: "q" };
	try {
		await act(async () =>
			root.render(
				<QueryClientProvider client={client}>
					<Reader />
				</QueryClientProvider>,
			),
		);
		mocks.save.mockResolvedValueOnce(undefined);
		await act(async () =>
			mutation.mutateAsync({ action: "prompt_tools", selection, scope }),
		);
		expect(mocks.save).toHaveBeenCalledWith("prompt_tools", selection, scope);
		expect(invalidate).toHaveBeenCalledWith({ queryKey: ["settings"] });
		invalidate.mockClear();
		client.setQueryData(["settings"], {
			model_selections: { rewrite: selection },
		});
		mocks.save.mockRejectedValueOnce(new Error("Runtime activation failed"));
		await act(async () => {
			await expect(
				mutation.mutateAsync({ action: "rewrite", selection: null }),
			).rejects.toThrow("Runtime activation failed");
		});
		expect(invalidate).toHaveBeenCalledWith({ queryKey: ["settings"] });
		expect(client.getQueryData(["settings"])).toEqual({
			model_selections: { rewrite: selection },
		});
	} finally {
		await act(async () => root.unmount());
		client.clear();
	}
});
