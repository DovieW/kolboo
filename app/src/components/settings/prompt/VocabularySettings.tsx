import {
	Button,
	Group,
	NativeSelect,
	Paper,
	Stack,
	Switch,
	Text,
	TextInput,
	Tooltip,
} from "@mantine/core";
import { useState } from "react";
import { useUpdateSTTVocabulary } from "../../../lib/queries/providers";
import models from "../../../lib/sttVocabularyModels.json";
import type { AppSettings } from "../../../lib/tauri";

type Vocabulary = NonNullable<AppSettings["stt_vocabulary"]>;
const EMPTY: Vocabulary = { entries: [], paid_models: [] };

export function VocabularySettings({
	provider,
	model,
	managed,
	saved,
}: {
	provider: string | null;
	model: string | null;
	managed: boolean;
	saved?: Vocabulary;
}) {
	const modelKey = `${provider}::${model}`;
	const capability =
		!managed && Object.hasOwn(models, modelKey)
			? models[modelKey as keyof typeof models]
			: null;
	const [term, setTerm] = useState("");
	const [onlyThisModel, setOnlyThisModel] = useState(false);
	const mutation = useUpdateSTTVocabulary();
	const { entries, paid_models: paidModels } = saved ?? EMPTY;
	const paid = capability?.[3] === true;
	const optedIn = paidModels.includes(modelKey);
	const trimmed = term.trim();
	const invalid = /[<>\p{Cc}]/u.test(trimmed);
	const scope = onlyThisModel ? modelKey : undefined;
	const duplicate = entries.some(
		(entry) => entry.term === trimmed && entry.model === scope,
	);
	const controlsDisabled = !capability || mutation.isPending;

	function add() {
		if (controlsDisabled || !trimmed || invalid || duplicate) return;
		mutation.mutate(
			{
				entries: [...entries, { term: trimmed, model: scope }],
				paid_models: paidModels,
			},
			{ onSuccess: () => setTerm("") },
		);
	}

	return (
		<Tooltip
			disabled={Boolean(capability)}
			label={
				managed
					? "Custom vocabulary isn’t available on this Managed route."
					: "This model doesn’t support native custom vocabulary."
			}
			events={{ hover: true, focus: true, touch: true }}
		>
			<Paper
				withBorder
				p="md"
				mb="md"
				tabIndex={capability ? undefined : 0}
				aria-disabled={!capability}
				style={{ opacity: capability ? 1 : 0.55 }}
			>
				<Text fw={600}>Custom vocabulary</Text>
				<Text size="sm" c="dimmed" mb="sm">
					Help the model recognize names and phrases. Vocabulary hints are sent
					to the selected provider with your transcription.
				</Text>
				<fieldset
					disabled={controlsDisabled}
					style={{ border: 0, margin: 0, padding: 0, minWidth: 0 }}
				>
					<Stack gap="xs">
						{paid && (
							<Switch
								label="Allow this model’s paid vocabulary add-on"
								description="Your provider may charge extra. Until you enable this, saved terms won’t be sent to this model."
								checked={optedIn}
								onChange={(event) =>
									mutation.mutate({
										entries,
										paid_models: event.currentTarget.checked
											? [...paidModels, modelKey]
											: paidModels.filter((key) => key !== modelKey),
									})
								}
							/>
						)}
						{capability &&
							entries.map((entry, index) => {
								if (entry.model && entry.model !== modelKey) return null;
								return (
									<Group
										key={JSON.stringify([entry.term, entry.model])}
										gap="xs"
									>
										<Text
											size="sm"
											style={{ flex: 1, overflowWrap: "anywhere" }}
											dir="auto"
										>
											{entry.term}
										</Text>
										<NativeSelect
											size="xs"
											aria-label={`Scope for ${entry.term}`}
											value={entry.model ? "model" : "shared"}
											data={[
												{ value: "shared", label: "All supported models" },
												{ value: "model", label: "This model only" },
											]}
											onChange={(event) => {
												const next =
													event.currentTarget.value === "model"
														? modelKey
														: undefined;
												mutation.mutate({
													entries: entries.flatMap((item, i) =>
														i !== index
															? [item]
															: entries.some(
																		(other, k) =>
																			k !== i &&
																			other.term === item.term &&
																			other.model === next,
																	)
																? []
																: [{ ...item, model: next }],
													),
													paid_models: paidModels,
												});
											}}
										/>
										<Button
											size="xs"
											variant="subtle"
											color="red"
											aria-label={`Remove ${entry.term}`}
											onClick={() =>
												mutation.mutate({
													entries: entries.filter((_, i) => i !== index),
													paid_models: paidModels,
												})
											}
										>
											Remove
										</Button>
									</Group>
								);
							})}
						<Group align="flex-end" gap="xs">
							<TextInput
								type="text"
								label="Word or phrase"
								value={term}
								maxLength={100}
								error={
									invalid
										? "Use a single line without angle brackets."
										: undefined
								}
								onChange={(event) => setTerm(event.currentTarget.value)}
								onKeyDown={(event) => {
									if (event.key === "Enter") {
										event.preventDefault();
										add();
									}
								}}
								style={{ flex: 1, minWidth: 140 }}
							/>
							<NativeSelect
								label="Use for"
								value={onlyThisModel ? "model" : "shared"}
								data={[
									{ value: "shared", label: "All supported models" },
									{ value: "model", label: "This model only" },
								]}
								onChange={(event) =>
									setOnlyThisModel(event.currentTarget.value === "model")
								}
							/>
							<Button onClick={add} disabled={!trimmed || invalid || duplicate}>
								Add
							</Button>
						</Group>
						{capability && (
							<Text size="xs" c="dimmed">
								Provider limits apply. Model-only entries are sent first.
							</Text>
						)}
						{mutation.isError && (
							<Text size="sm" c="red" role="alert">
								Couldn’t save custom vocabulary. Try again.
							</Text>
						)}
					</Stack>
				</fieldset>
			</Paper>
		</Tooltip>
	);
}
