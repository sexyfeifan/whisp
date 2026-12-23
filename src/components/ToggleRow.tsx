import { useId } from "react";
import { Switch } from "./ui/switch";

export function ToggleRow({
  label, description, value, onChange, disabled,
}: { label: string; description: string; value: boolean; onChange: (next: boolean) => void; disabled?: boolean }) {
  const labelId = useId();
  const descriptionId = useId();

  return (
    <div className="flex items-center justify-between gap-3 p-3 rounded-lg" style={{ border: "1px solid hsl(var(--hairline))" }}>
      <div className="min-w-0">
        <div id={labelId} className="text-sm font-medium" style={{ color: "hsl(var(--ink))" }}>{label}</div>
        {description && (
          <div id={descriptionId} className="text-xs mt-0.5" style={{ color: "hsl(var(--steel))" }}>{description}</div>
        )}
      </div>
      <Switch checked={value} onCheckedChange={onChange} disabled={disabled} labelledBy={labelId} describedBy={description ? descriptionId : undefined} />
    </div>
  );
}
