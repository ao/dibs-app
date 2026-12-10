/**
 * The provider and model saved for Ask — and nothing else — or why there is none: what the
 * field's ⌘↵ card (`clipboard/useFieldAsk.ts`) and the `!` scope's ⌘↵ (`clipboard/shell/
 * useShellAsk.ts`) send with. Never a fallback to whichever provider has a key: the user chose
 * one provider for Ask, and a question asked from anywhere goes there or nowhere.
 *
 * One rule in one place; each caller says only how its user gets to Ask to fix what is missing
 * ([`AskDoor`]), because the field's card has ⌘J and the shell's does not.
 */
import { ASK_SETTINGS, stringSetting } from './askSettings';
import { recommendedModel, sendGate } from './models';
import type { AiProviderInfo, ModelChoice } from './types';

/** How a sentence about what is missing ends: where the user goes to fix it. */
export interface AskDoor {
  /** "⌘J opens Ask to choose one." */
  readonly choose: string;
  /** "⌘J opens Ask to add one." */
  readonly addKey: string;
  /** "⌘J opens Ask to choose a model." */
  readonly chooseModel: string;
  /** What joins the problem to the door: `. ` or ` — `. */
  readonly joiner: string;
}

export type SavedChoice = { readonly choice: ModelChoice; readonly via: string } | { readonly blocked: string };

export function savedChoice(
  providers: readonly AiProviderInfo[],
  settings: Readonly<Record<string, unknown>>,
  door: AskDoor,
): SavedChoice {
  const say = (problem: string, fix: string) => ({ blocked: `${problem}${door.joiner}${fix}` });
  const providerId = stringSetting(settings as Record<string, unknown>, ASK_SETTINGS.provider);
  if (providerId === null) return say('No provider is chosen for Ask yet', door.choose);
  const provider = providers.find((candidate) => candidate.id === providerId);
  if (!provider) return say(`Ask’s provider (${providerId}) is not available`, door.choose);
  const savedModel = stringSetting(settings as Record<string, unknown>, ASK_SETTINGS.model);
  const gate = sendGate([...providers], { provider: provider.id, model: savedModel ?? '' });
  if (!gate.ok) {
    return gate.reason === 'missing-key'
      ? say(`${gate.providerName} has no API key yet`, door.addKey)
      : { blocked: `${gate.providerName}: ${gate.message}` };
  }
  // No model saved means the provider's own recommendation — what Ask itself sends then. A model
  // saved and no longer offered is a choice that cannot be honoured, so it is not replaced.
  const model =
    savedModel === null ? recommendedModel(provider) : provider.models.find((m) => m.id === savedModel) ?? null;
  if (model === null) {
    return savedModel === null
      ? say(`${provider.name} offers no models right now`, door.choose)
      : say(`${provider.name} no longer offers ${savedModel}`, door.chooseModel);
  }
  return { choice: { provider: provider.id, model: model.id }, via: `${model.label} · ${provider.name}` };
}
