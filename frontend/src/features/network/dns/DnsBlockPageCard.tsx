import { useState } from "react";
import { Button } from "@vantyr/ui/components/button";
import { Textarea } from "@vantyr/ui/components/textarea";
import { validateBlockPageHtml } from "@/api/dnsManagementValidation";
import type { DnsDesiredView } from "@/api/types";
import { SettingsSection } from "@/features/network/components/SettingsSection";
import type { DnsEditor } from "./dnsEditor";
import { DRAFT_OVERWRITES, ResetMenu, SettingsActionBar } from "./SettingsActionBar";

/** Starting points. They are ordinary snippets: after saving, the server's own cleaned copy is shown. */
const PRESETS = [
  {
    name: "Simple",
    html: "<h1>This site is blocked</h1><p>This website isn’t available on this network.</p><p>If you think this is a mistake, ask a parent.</p>",
  },
  {
    name: "Homework time",
    html: "<h1>Not right now</h1><p>This site is paused so you can focus. Come back later.</p>",
  },
  {
    name: "Ask a parent",
    html: "<h1>Blocked</h1><p>A parent has blocked this site.</p><p>Ask them if you need it for something.</p>",
  },
] as const;

/**
 * The preview is an isolated document: no scripts, no network, no access to this page. It is only an
 * approximation (the real page sits in a fixed shell that Vantyr controls), and it is never put into
 * this page's own DOM.
 */
function previewDocument(html: string) {
  return `<!doctype html><meta charset="utf-8"><meta http-equiv="Content-Security-Policy" content="default-src 'none'; style-src 'unsafe-inline'"><style>body{font:16px/1.5 system-ui,sans-serif;margin:24px;color:#e5e5e5;background:#161616}h1,h2,h3{margin:.2em 0}</style><body>${html}`;
}

/**
 * The text of the page shown when a blocked name is sent to a Vantyr page. Only plain structural text is
 * allowed: the server removes links, images, styles, forms and scripts and keeps its own cleaned copy.
 */
export function DnsBlockPageCard({
  desired,
  editor,
}: {
  desired: DnsDesiredView | null;
  editor: DnsEditor;
}) {
  const saved = desired?.config.runtime.block_page_html;
  const managed = saved !== undefined;
  const version = editor.expectedVersion;
  const [draft, setDraft] = useState<{ text: string; basis: number } | null>(null);
  const text = draft?.text ?? saved ?? "";
  const dirty = draft !== null && draft.text !== (saved ?? "");
  const moved = dirty && draft.basis !== version;
  const locked = editor.busy || editor.conflict;
  const problem = dirty ? validateBlockPageHtml(text) : null;
  const change = (next: string) => setDraft({ text: next, basis: draft?.basis ?? version });

  const save = async () => {
    const ok = await editor.run([{ op: "set_block_page_html", html: text }], version);
    if (ok) setDraft(null);
  };
  const reset = async () => {
    const ok = await editor.run([{ op: "reset_block_page_html" }], version);
    if (ok) setDraft(null);
  };

  return (
    <SettingsSection
      title="Block page"
      help="Only http sites can show it. Secure (https) sites show the browser’s own error. Links, images, styles and scripts are removed."
      action={
        managed ? (
          <ResetMenu
            name="Block page"
            label="Use the built-in page"
            title="Use the built-in block page?"
            confirmLabel="Use built-in page"
            disabled={locked}
            onConfirm={reset}
          />
        ) : null
      }
    >
      <div
        role="group"
        aria-label="Start from a template"
        className="flex flex-wrap gap-2 px-5 py-3"
      >
        {PRESETS.map((preset) => (
          <Button
            key={preset.name}
            variant="outline"
            size="sm"
            disabled={locked}
            onClick={() => change(preset.html)}
          >
            {preset.name}
          </Button>
        ))}
      </div>
      <div className="grid gap-5 px-5 py-4 lg:grid-cols-2">
        <div className="flex flex-col gap-1.5">
          <Textarea
            aria-label="Page text"
            value={text}
            disabled={locked}
            spellCheck={false}
            aria-invalid={problem ? true : undefined}
            placeholder="<h1>This site is blocked</h1>"
            className="min-h-64 flex-1 font-mono text-[0.8125rem]"
            onChange={(e) => change(e.target.value)}
          />
          {problem ? (
            <p role="alert" className="text-xs text-destructive">
              {problem}
            </p>
          ) : null}
        </div>
        <BlockPagePreview text={text} />
      </div>
      <SettingsActionBar
        dirty={dirty}
        warning={moved ? DRAFT_OVERWRITES : undefined}
        onDiscard={() => setDraft(null)}
        onSave={() => void save()}
        saveDisabled={!dirty || problem !== null}
        busy={locked}
      />
    </SettingsSection>
  );
}

function BlockPagePreview({ text }: { text: string }) {
  if (text.trim() === "")
    return (
      <p className="flex min-h-64 items-center justify-center rounded-lg bg-[#161616] px-4 text-sm text-muted-foreground">
        Vantyr’s built-in page
      </p>
    );
  return (
    <iframe
      title="Block page preview"
      sandbox=""
      srcDoc={previewDocument(text)}
      className="h-full min-h-64 w-full rounded-lg bg-[#161616]"
    />
  );
}
