import type { ReactNode } from 'react';

interface PanelProps {
  title: string;
  code?: string;
  meta?: ReactNode;
  children: ReactNode;
  className?: string;
}

export function Panel({ title, code, meta, children, className }: PanelProps) {
  return (
    <section className={className ? `panel ${className}` : 'panel'}>
      <header className="panel__head">
        <h2 className="panel__title">{title}</h2>
        {code ? <span className="panel__code">{code}</span> : null}
        {meta ? <div className="panel__meta">{meta}</div> : null}
      </header>
      <div className="panel__body">{children}</div>
    </section>
  );
}

export function Stat({ label, value, hint }: { label: string; value: ReactNode; hint?: string }) {
  return (
    <div className="stat">
      <span className="stat__label">{label}</span>
      <span className="stat__value">{value}</span>
      {hint ? <span className="stat__hint">{hint}</span> : null}
    </div>
  );
}
