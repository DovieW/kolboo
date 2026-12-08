// @vitest-environment happy-dom
import { MantineProvider } from "@mantine/core";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { VocabularySettings } from "./VocabularySettings";

const mock = vi.hoisted(() => ({
	mutate: vi.fn(),
	isPending: false,
	isError: false,
}));
vi.mock("../../../lib/queries/providers", () => ({
	useUpdateSTTVocabulary: () => mock,
}));

describe("Custom vocabulary", () => {
	let host: HTMLDivElement;
	let root: ReturnType<typeof createRoot>;
	beforeEach(() => {
		Reflect.set(globalThis, "IS_REACT_ACT_ENVIRONMENT", true);
		mock.mutate.mockReset();
		mock.isPending = false;
		mock.isError = false;
		host = document.createElement("div");
		document.body.append(host);
		root = createRoot(host);
	});
	afterEach(async () => {
		await act(async () => root.unmount());
		host.remove();
	});

	async function render(
		provider: string,
		model: string,
		managed = false,
		saved = {
			entries: [
				{ term: "Shared Name" },
				{ term: "Private Name", model: "openai::gpt-transcribe" },
				{ term: "Other Name", model: "deepgram::nova-3" },
			],
			paid_models: [] as string[],
		},
	) {
		await act(async () =>
			root.render(
				<MantineProvider>
					<VocabularySettings
						provider={provider}
						model={model}
						managed={managed}
						saved={saved}
					/>
				</MantineProvider>,
			),
		);
	}

	it.each([
		["whisper-1", false],
		["gpt-transcribe", true],
	] as const)(
		"disables all controls for model %s, managed=%s",
		async (model, managed) => {
			await render("openai", model, managed);
			expect(host.querySelector("fieldset")?.disabled).toBe(true);
			expect(
				host.querySelector("[aria-disabled=true]")?.getAttribute("tabindex"),
			).toBe("0");
			expect(host.textContent).not.toContain("Shared Name");
			expect(mock.mutate).not.toHaveBeenCalled();
		},
	);

	it("shows shared and current-model entries, and can change scope or remove", async () => {
		await render("openai", "gpt-transcribe");
		expect(host.querySelector("fieldset")?.disabled).toBe(false);
		expect(host.textContent).toContain("Shared Name");
		expect(host.textContent).toContain("Private Name");
		expect(host.textContent).not.toContain("Other Name");
		const select = host.querySelector<HTMLSelectElement>(
			'select[aria-label="Scope for Private Name"]',
		);
		if (!select) throw new Error("Missing scope editor");
		await act(async () => {
			select.value = "shared";
			select.dispatchEvent(new Event("change", { bubbles: true }));
		});
		expect(mock.mutate).toHaveBeenLastCalledWith({
			entries: [
				{ term: "Shared Name" },
				{ term: "Private Name" },
				{ term: "Other Name", model: "deepgram::nova-3" },
			],
			paid_models: [],
		});
		await act(async () =>
			host
				.querySelector<HTMLButtonElement>(
					'button[aria-label="Remove Shared Name"]',
				)
				?.click(),
		);
		expect(mock.mutate).toHaveBeenLastCalledWith(
			expect.objectContaining({
				entries: [
					{ term: "Private Name", model: "openai::gpt-transcribe" },
					{ term: "Other Name", model: "deepgram::nova-3" },
				],
			}),
		);
	});

	it("requires model-specific opt-in for paid vocabulary", async () => {
		await render("elevenlabs", "scribe_v2");
		const control = host.querySelector<HTMLInputElement>("input[role=switch]");
		expect(control?.checked).toBe(false);
		expect(mock.mutate).not.toHaveBeenCalled();
		await act(async () => {
			control?.click();
		});
		expect(mock.mutate).toHaveBeenLastCalledWith(
			expect.objectContaining({
				paid_models: ["elevenlabs::scribe_v2"],
			}),
		);
		await render("elevenlabs", "scribe_v2", false, {
			entries: [],
			paid_models: ["elevenlabs::scribe_v2", "assemblyai::universal-2"],
		});
		expect(control?.checked).toBe(true);
		await act(async () => {
			control?.click();
		});
		expect(mock.mutate).toHaveBeenLastCalledWith({
			entries: [],
			paid_models: ["assemblyai::universal-2"],
		});
	});

	it("merges an existing entry in the destination scope instead of duplicating it", async () => {
		await render("openai", "gpt-transcribe", false, {
			entries: [
				{ term: "Name" },
				{ term: "Name", model: "openai::gpt-transcribe" },
			],
			paid_models: [],
		});
		const select = host.querySelector<HTMLSelectElement>(
			'select[aria-label="Scope for Name"]',
		);
		if (!select) throw new Error("Missing scope control");
		await act(async () => {
			select.value = "model";
			select.dispatchEvent(new Event("change", { bubbles: true }));
		});
		expect(mock.mutate).toHaveBeenLastCalledWith({
			entries: [{ term: "Name", model: "openai::gpt-transcribe" }],
			paid_models: [],
		});
	});

	it("shows a failed save and locks controls while a save is pending", async () => {
		mock.isError = true;
		await render("deepgram", "nova-3");
		expect(host.querySelector("[role=alert]")?.textContent).toContain(
			"Couldn’t save",
		);
		mock.isPending = true;
		await render("deepgram", "nova-3");
		expect(host.querySelector("fieldset")?.disabled).toBe(true);
	});

	it("adds a model-only phrase with Enter and rejects invalid or duplicate terms", async () => {
		await render("openai", "gpt-transcribe");
		const input = host.querySelector<HTMLInputElement>('input[type="text"]');
		const scope = Array.from(host.querySelectorAll("select")).at(-1);
		const add = Array.from(host.querySelectorAll("button")).find(
			(button) => button.textContent === "Add",
		);
		const setter = Object.getOwnPropertyDescriptor(
			HTMLInputElement.prototype,
			"value",
		)?.set;
		if (!input || !scope || !add || !setter)
			throw new Error("Missing vocabulary controls");
		const type = (value: string) =>
			act(async () => {
				setter.call(input, value);
				input.dispatchEvent(new Event("input", { bubbles: true }));
			});
		await type("<invalid>");
		expect(add.disabled).toBe(true);
		await act(async () => {
			input.dispatchEvent(
				new KeyboardEvent("keydown", { key: "Enter", bubbles: true }),
			);
		});
		expect(mock.mutate).not.toHaveBeenCalled();
		await type("Shared Name");
		expect(add.disabled).toBe(true);
		await type("  New Acronym  ");
		expect(add.disabled).toBe(false);
		await act(async () => {
			scope.value = "model";
			scope.dispatchEvent(new Event("change", { bubbles: true }));
		});
		await act(async () => {
			input.dispatchEvent(
				new KeyboardEvent("keydown", { key: "Enter", bubbles: true }),
			);
		});
		expect(mock.mutate).toHaveBeenLastCalledWith(
			expect.objectContaining({
				entries: expect.arrayContaining([
					{ term: "New Acronym", model: "openai::gpt-transcribe" },
				]),
			}),
			expect.objectContaining({ onSuccess: expect.any(Function) }),
		);
		const save = mock.mutate.mock.lastCall?.[1];
		await act(async () => save.onSuccess());
		expect(input.value).toBe("");
		await act(async () => {
			input.dispatchEvent(
				new KeyboardEvent("keydown", { key: "Escape", bubbles: true }),
			);
		});
		expect(mock.mutate).toHaveBeenCalledTimes(1);
	});
});
