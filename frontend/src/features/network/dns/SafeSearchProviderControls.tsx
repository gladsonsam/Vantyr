import type { DnsSafeSearchYouTube } from "@/api/types";
import { type SafeSearchForm } from "./dnsSafeSearchForm";
import { ProviderLabel } from "./ProviderIcon";
import { Choice, SettingRow, SwitchRow } from "./SettingRow";

const YOUTUBE_OPTIONS: { value: DnsSafeSearchYouTube; label: string }[] = [
  { value: "off", label: "Off" },
  { value: "moderate", label: "Moderate" },
  { value: "strict", label: "Strict" },
];

/** The three provider rows shared by the household default and the per-device SafeSearch editors. */
export function SafeSearchProviderControls({
  form,
  locked,
  change,
}: {
  form: SafeSearchForm;
  locked: boolean;
  change: (patch: Partial<SafeSearchForm>) => void;
}) {
  return (
    <>
      <SwitchRow
        label={<ProviderLabel provider="google" />}
        name="Google safe search"
        disabled={locked}
        checked={form.google}
        onChange={(google) => change({ google })}
      />
      <SwitchRow
        label={<ProviderLabel provider="bing" />}
        name="Bing safe search"
        disabled={locked}
        checked={form.bing}
        onChange={(bing) => change({ bing })}
      />
      <SettingRow label={<ProviderLabel provider="youtube" label="YouTube Restricted Mode" />}>
        <Choice
          label="YouTube Restricted Mode"
          className="md:w-40"
          value={form.youtube}
          disabled={locked}
          onChange={(youtube) => change({ youtube })}
          options={YOUTUBE_OPTIONS}
        />
      </SettingRow>
    </>
  );
}
