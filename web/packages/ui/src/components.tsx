import type { ButtonHTMLAttributes, HTMLAttributes, ReactNode } from "react";

const cx = (...parts: (string | false | null | undefined)[]) => parts.filter(Boolean).join(" ");

export interface CardProps extends Omit<HTMLAttributes<HTMLElement>, "title"> {
  title?: ReactNode;
  subtitle?: ReactNode;
  actions?: ReactNode;
  /** Less padding, for a table that fills the card. */
  flush?: boolean;
}

export function Card({ title, subtitle, actions, flush, className, children, ...rest }: CardProps) {
  return (
    <section className={cx("sp-card", flush && "sp-flush", className)} {...rest}>
      {(title || actions) && (
        <header className="sp-card-head">
          <div>
            {title && <h3 className="sp-card-title">{title}</h3>}
            {subtitle && <p className="sp-card-sub">{subtitle}</p>}
          </div>
          {actions && <div className="sp-card-actions">{actions}</div>}
        </header>
      )}
      {children}
    </section>
  );
}

export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: "primary" | "secondary" | "link" | "danger";
  size?: "normal" | "small";
}

export function Button({ variant = "primary", size = "normal", className, type = "button", ...rest }: ButtonProps) {
  return (
    <button
      type={type}
      className={cx("sp-btn", variant !== "primary" && `sp-${variant}`, size === "small" && "sp-small", className)}
      {...rest}
    />
  );
}

export type Tone = "neutral" | "ok" | "warn" | "pos" | "neg" | "flag";

export interface ChipProps extends HTMLAttributes<HTMLSpanElement> {
  tone?: Tone;
}

export function Chip({ tone = "neutral", className, ...rest }: ChipProps) {
  return <span className={cx("sp-chip", tone !== "neutral" && `sp-${tone}`, className)} {...rest} />;
}

export interface StatProps extends HTMLAttributes<HTMLDivElement> {
  label: ReactNode;
  value: ReactNode;
  sub?: ReactNode;
  /** Colours the value: pos (profit) or neg (loss). */
  tone?: "pos" | "neg";
}

export function Stat({ label, value, sub, tone, className, ...rest }: StatProps) {
  return (
    <div className={cx("sp-stat", tone && `sp-${tone}`, className)} {...rest}>
      <div className="sp-stat-label">{label}</div>
      <div className="sp-stat-value">{value}</div>
      {sub != null && <div className="sp-stat-sub">{sub}</div>}
    </div>
  );
}

export interface Column<Row> {
  key: string;
  label: ReactNode;
  /** Right-aligned, for numbers. */
  numeric?: boolean;
  render?: (row: Row, index: number) => ReactNode;
}

export interface TableProps<Row> {
  columns: Column<Row>[];
  rows: Row[];
  rowKey?: (row: Row, index: number) => string | number;
  empty?: ReactNode;
  className?: string;
}

export function Table<Row>({ columns, rows, rowKey, empty, className }: TableProps<Row>) {
  if (rows.length === 0 && empty != null) return <Empty>{empty}</Empty>;
  return (
    <div className="sp-table-wrap">
      <table className={cx("sp-table", className)}>
        <thead>
          <tr>
            {columns.map((c) => (
              <th key={c.key} className={c.numeric ? "sp-r" : undefined}>
                {c.label}
              </th>
            ))}
          </tr>
        </thead>
        <tbody>
          {rows.map((row, i) => (
            <tr key={rowKey ? rowKey(row, i) : i}>
              {columns.map((c) => (
                <td key={c.key} className={c.numeric ? "sp-r" : undefined}>
                  {c.render ? c.render(row, i) : String((row as Record<string, unknown>)[c.key] ?? "")}
                </td>
              ))}
            </tr>
          ))}
        </tbody>
      </table>
    </div>
  );
}

export interface EmptyProps extends Omit<HTMLAttributes<HTMLDivElement>, "title"> {
  title?: ReactNode;
}

export function Empty({ title, children, className, ...rest }: EmptyProps) {
  return (
    <div className={cx("sp-empty", className)} {...rest}>
      {title && <p className="sp-empty-title">{title}</p>}
      {children}
    </div>
  );
}

export interface FieldProps extends Omit<HTMLAttributes<HTMLLabelElement>, "children"> {
  label: ReactNode;
  hint?: ReactNode;
  error?: ReactNode;
  /** The control: an <input className="sp-input">, a <select>, or anything else. */
  children: ReactNode;
}

export function Field({ label, hint, error, children, className, ...rest }: FieldProps) {
  return (
    <label className={cx("sp-field", className)} {...rest}>
      <span>{label}</span>
      {children}
      {error ? <span className="sp-field-error">{error}</span> : hint ? <span className="sp-field-hint">{hint}</span> : null}
    </label>
  );
}
