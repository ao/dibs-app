/** `bool` — a macOS-style switch. */
export interface SwitchProps {
  id: string;
  labelledBy: string;
  describedBy?: string | undefined;
  checked: boolean;
  invalid?: boolean;
  onChange: (next: boolean) => void;
}

export function Switch({ id, labelledBy, describedBy, checked, invalid, onChange }: SwitchProps) {
  return (
    <button
      type="button"
      id={id}
      role="switch"
      aria-checked={checked}
      aria-labelledby={labelledBy}
      aria-describedby={describedBy}
      aria-invalid={invalid || undefined}
      className="dibs-switch"
      onClick={() => onChange(!checked)}
    >
      <span className="dibs-switch-knob" aria-hidden />
    </button>
  );
}
