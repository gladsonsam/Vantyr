import type { ReactNode } from "react";
import { Field, FieldLabel } from "@vantyr/ui/components/field";
import { HelpTip } from "@/components/common/HelpTip";

/** Shared schedule layout; each rule form owns its typed fields and validation. */
export function RuleScheduleSection({
  toggle,
  children,
}: {
  toggle: ReactNode;
  children: ReactNode;
}) {
  return (
    <Field>
      <div className="flex items-center gap-1.5">
        <FieldLabel>Schedule</FieldLabel>
        <HelpTip>Times follow each device’s own clock.</HelpTip>
      </div>
      <div className="flex flex-col gap-3">
        {toggle}
        {children}
      </div>
    </Field>
  );
}
