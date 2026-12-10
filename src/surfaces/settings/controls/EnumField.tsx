/**
 * `enum` — a segmented control for a handful of variants, a select for more.
 *
 * The cutoff is width, not taste: five segments (`appearance.popupAt`) no longer
 * fit the control column at the panel's width without truncating labels, and a
 * truncated segment is worse than a popup menu. macOS makes the same switch.
 *
 * Variant labels are humanized from the wire value (`lastCopiedAt` → "Last
 * copied at"), so adding a variant in Rust needs no string here.
 */
import { useRef } from 'react';
import { humanize } from '../schema';

const MAX_SEGMENTS = 4;

export interface EnumFieldProps {
  id: string;
  labelledBy: string;
  describedBy?: string | undefined;
  value: string;
  variants: readonly string[];
  invalid?: boolean;
  onChange: (next: string) => void;
}

export function EnumField(props: EnumFieldProps) {
  return props.variants.length <= MAX_SEGMENTS ? <Segmented {...props} /> : <SelectField {...props} />;
}

function Segmented({
  id,
  labelledBy,
  describedBy,
  value,
  variants,
  invalid,
  onChange,
}: EnumFieldProps) {
  const refs = useRef<(HTMLButtonElement | null)[]>([]);
  const current = variants.indexOf(value);

  const moveTo = (index: number) => {
    const clamped = Math.max(0, Math.min(index, variants.length - 1));
    const next = variants[clamped];
    if (next === undefined) return;
    refs.current[clamped]?.focus();
    // An arrow held past either end key-repeats into a clamp that lands where it
    // started, and every write is a settings.json flush, each waiting its turn
    // behind the one before (`settingsIpc.ts`).
    if (next === value) return;
    onChange(next);
  };

  return (
    <div
      id={id}
      role="radiogroup"
      aria-labelledby={labelledBy}
      aria-describedby={describedBy}
      aria-invalid={invalid || undefined}
      className="dibs-segmented"
      onKeyDown={(e) => {
        if (e.key === 'ArrowRight' || e.key === 'ArrowDown') {
          e.preventDefault();
          moveTo(current + 1);
        } else if (e.key === 'ArrowLeft' || e.key === 'ArrowUp') {
          e.preventDefault();
          moveTo(current - 1);
        }
      }}
    >
      {variants.map((variant, i) => {
        const selected = variant === value;
        return (
          <button
            key={variant}
            ref={(el) => {
              refs.current[i] = el;
            }}
            type="button"
            role="radio"
            aria-checked={selected}
            // Roving tabindex: one stop for the whole group, arrows inside it.
            tabIndex={selected || (current === -1 && i === 0) ? 0 : -1}
            className="dibs-segment"
            onClick={() => onChange(variant)}
          >
            {humanize(variant)}
          </button>
        );
      })}
    </div>
  );
}

function SelectField({
  id,
  labelledBy,
  describedBy,
  value,
  variants,
  invalid,
  onChange,
}: EnumFieldProps) {
  return (
    <select
      id={id}
      className="dibs-input dibs-select"
      aria-labelledby={labelledBy}
      aria-describedby={describedBy}
      aria-invalid={invalid || undefined}
      value={value}
      onChange={(e) => onChange(e.target.value)}
    >
      {/* A stored value the schema no longer lists still shows, rather than
          silently displaying the first variant as if it were current. */}
      {!variants.includes(value) && <option value={value}>{humanize(value)}</option>}
      {variants.map((variant) => (
        <option key={variant} value={variant}>
          {humanize(variant)}
        </option>
      ))}
    </select>
  );
}
