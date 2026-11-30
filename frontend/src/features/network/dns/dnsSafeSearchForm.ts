import type { DnsSafeSearchSettings, DnsSafeSearchYouTube } from "@/api/types";

/** Shared look for the provider switches in both the global and per-device editors. */
/**
 * Editable draft state only. It is built from a saved policy or an explicit opt-in, and becomes the
 * wire DTO only on Save. It never pretends to be a reading of an unmanaged gateway's local setting.
 */
export interface SafeSearchForm {
  enabled: boolean;
  google: boolean;
  bing: boolean;
  youtube: DnsSafeSearchYouTube;
}

/**
 * The policy offered when an operator deliberately chooses to start managing safe search. These are
 * proposed values, not a discovered baseline: an unmanaged gateway's local setting is unknown here.
 */
export function newSafeSearchForm(): SafeSearchForm {
  return { enabled: true, google: true, bing: true, youtube: "strict" };
}

/** Only call for a managed policy. An unmanaged slot has no values to read into a form. */
export function formOfSafeSearch(saved: DnsSafeSearchSettings): SafeSearchForm {
  return {
    enabled: saved.enabled,
    google: saved.google ?? false,
    bing: saved.bing ?? false,
    youtube: saved.youtube ?? "off",
  };
}

/** Explicit booleans and a closed mode: `enabled` is always present, even when it is false. */
export function safeSearchOf(form: SafeSearchForm): DnsSafeSearchSettings {
  return {
    enabled: form.enabled,
    google: form.google,
    bing: form.bing,
    youtube: form.youtube,
  };
}

export function sameSafeSearchForm(a: SafeSearchForm, b: SafeSearchForm): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}
