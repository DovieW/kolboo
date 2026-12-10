// @vitest-environment happy-dom
import { MantineProvider } from "@mantine/core";
import { act } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import {
	createHotkeyDuplicateSchema,
	HotkeyShortcutCardSchema,
} from "../../lib/hotkeys";
import { HotkeySettings } from "./HotkeySettings";

const state = vi.hoisted(() => ({
	create: vi.fn(),
	assignments: null as Record<string, string | null> | null,
	assignmentError: false,
	refresh: vi.fn(),
	open: vi.fn(),
}));
vi.mock("../../lib/tauri", () => ({
	tauriAPI: { openDesktopShortcutSettings: state.open },
}));
vi.mock("../../lib/queries", () => ({
	useDesktopShortcutAssignments: () => ({
		data: state.assignments,
		isError: state.assignmentError,
		refetch: state.refresh,
	}),
	useSettings: () => ({
		data: {
			hotkey_shortcuts: [
				{
					id: "saved-open",
					type: "show_window",
					hotkey: { modifiers: ["ctrl"], key: "KeyK" },
				},
			],
		},
		isLoading: false,
	}),
	useCreateHotkeyShortcutCard: () => ({
		mutate: state.create,
		isPending: false,
	}),
	useUpdateHotkeyShortcutCard: () => ({ mutate: vi.fn(), isPending: false }),
	useDeleteHotkeyShortcutCard: () => ({ mutate: vi.fn(), isPending: false }),
	useResetHotkeysToDefaults: () => ({ mutate: vi.fn(), isPending: false }),
}));

it("renders a saved Open Kolboo card and adds Stop and Send unbound", async () => {
	Reflect.set(globalThis, "IS_REACT_ACT_ENVIRONMENT", true);
	const host = document.createElement("div");
	document.body.append(host);
	const root = createRoot(host);
	try {
		await act(async () =>
			root.render(
				<MantineProvider env="test">
					<HotkeySettings />
				</MantineProvider>,
			),
		);
		expect(host.textContent).toContain("Show and focus the main window");
		expect(host.textContent).not.toContain("Desktop shortcut assignments");
		const select = host.querySelector<HTMLInputElement>(
			'input[placeholder="Choose shortcut type"]',
		);
		if (!select) throw new Error("Missing shortcut type selector");
		await act(async () => select.click());
		const option = [
			...document.querySelectorAll<HTMLElement>('[role="option"]'),
		].find((el) => el.textContent === "Stop and Send");
		if (!option) throw new Error("Missing Stop and Send option");
		await act(async () => option.click());
		const add = [...host.querySelectorAll("button")].find(
			(el) => el.textContent === "Add shortcut",
		);
		if (!add) throw new Error("Missing add shortcut button");
		await act(async () => add.click());
		expect(state.create).toHaveBeenCalledWith({
			id: expect.any(String),
			type: "stop_and_send",
			hotkey: null,
		});
	} finally {
		await act(async () => root.unmount());
		host.remove();
	}
});

it("shows what the desktop assigned, refreshes on focus, and guides older portals", async () => {
	Reflect.set(globalThis, "IS_REACT_ACT_ENVIRONMENT", true);
	const host = document.createElement("div");
	document.body.append(host);
	const root = createRoot(host);
	const render = () =>
		act(async () =>
			root.render(
				<MantineProvider env="test">
					<HotkeySettings />
				</MantineProvider>,
			),
		);
	try {
		state.assignments = { "saved-open": "F3" };
		await render();
		expect(host.textContent).toContain("Requested shortcut");
		expect(host.textContent).toContain("Desktop assignment: F3");
		window.dispatchEvent(new Event("focus"));
		expect(state.refresh).toHaveBeenCalledTimes(1);
		const findButton = (label: string) => {
			const button = [...host.querySelectorAll("button")].find(
				(item) => item.textContent === label,
			);
			if (!button) throw new Error(`Missing ${label} button`);
			return button;
		};
		await act(async () => findButton("Refresh assignments").click());
		expect(state.refresh).toHaveBeenCalledTimes(2);
		state.open
			.mockResolvedValueOnce(false)
			.mockResolvedValueOnce(true)
			.mockRejectedValueOnce(new Error("unavailable"));
		const open = findButton("Open desktop shortcut settings");
		await act(async () => open.click());
		expect(host.textContent).toContain(
			"System Settings → Keyboard → Shortcuts",
		);
		await act(async () => open.click());
		expect(host.textContent).not.toContain(
			"System Settings → Keyboard → Shortcuts",
		);
		await act(async () => open.click());
		expect(host.textContent).toContain(
			"System Settings → Keyboard → Shortcuts",
		);
		state.assignments = { "saved-open": null };
		await render();
		expect(host.textContent).toContain("Desktop assignment: Not assigned");
		state.assignments = null;
		state.assignmentError = true;
		await render();
		expect(host.textContent).toContain("Could not check");
		expect(host.textContent).toContain("Desktop assignment: Not confirmed");
	} finally {
		await act(async () => root.unmount());
		host.remove();
		state.assignments = null;
		state.assignmentError = false;
	}
});

it("preserves a saved Stop and Send card and detects conflicts with Toggle", () => {
	const hotkey = { modifiers: [], key: "F4" };
	const card = { id: "send", type: "stop_and_send", hotkey };
	expect(HotkeyShortcutCardSchema.parse(card)).toEqual(card);
	const result = createHotkeyDuplicateSchema(
		{ stop_and_send: hotkey },
		"toggle",
	).safeParse(hotkey);
	expect(result.success).toBe(false);
	if (!result.success)
		expect(result.error.issues[0]?.message).toContain("stop and send");
});

it("accepts window cards and rejects a duplicate window shortcut without needing a legacy setting", () => {
	const hotkey = { modifiers: ["ctrl"], key: "KeyK" };
	expect(
		HotkeyShortcutCardSchema.parse({ id: "open", type: "show_window", hotkey }),
	).toEqual({ id: "open", type: "show_window", hotkey });
	const result = createHotkeyDuplicateSchema(
		{ show_window: hotkey },
		"toggle",
	).safeParse(hotkey);
	expect(result.success).toBe(false);
	if (result.success) throw new Error("Duplicate accepted");
	expect(result.error.issues[0]?.message).toContain("open Kolboo");
	expect(
		createHotkeyDuplicateSchema(
			{ show_window: hotkey },
			"show_window",
		).safeParse(hotkey).success,
	).toBe(true);
});
