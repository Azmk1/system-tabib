import { useId } from 'react';

import { usageTone, type Tone } from '../lib/format';

interface RingProps {
  value: number;
  tone: Tone;
  label: string;
  size?: number;
  stroke?: number;
  caption?: string;
}

/**
 * Hand-rolled SVG gauge. A charting library would add hundreds of kilobytes for
 * one arc and one polyline.
 */
export function Ring({ value, tone, label, size = 150, stroke = 9, caption }: RingProps) {
  const clamped = Number.isFinite(value) ? Math.min(100, Math.max(0, value)) : 0;
  const radius = (size - stroke) / 2;
  const circumference = 2 * Math.PI * radius;
  const center = size / 2;

  return (
    <div
      className={`ring ring--${tone}`}
      style={{ width: size, height: size }}
      role="img"
      aria-label={`${label}: ${clamped.toFixed(0)} percent`}
    >
      <svg width={size} height={size} viewBox={`0 0 ${size} ${size}`} aria-hidden="true">
        <circle
          className="ring__track"
          cx={center}
          cy={center}
          r={radius}
          fill="none"
          strokeWidth={stroke}
        />
        {/* Halo instead of an SVG blur filter: a wide, faint copy of the arc. */}
        <circle
          className="ring__halo"
          cx={center}
          cy={center}
          r={radius}
          fill="none"
          strokeWidth={stroke * 2}
          strokeLinecap="round"
          strokeDasharray={circumference}
          strokeDashoffset={circumference * (1 - clamped / 100)}
          transform={`rotate(-90 ${center} ${center})`}
        />
        <circle
          className="ring__value"
          cx={center}
          cy={center}
          r={radius}
          fill="none"
          strokeWidth={stroke}
          strokeLinecap="round"
          strokeDasharray={circumference}
          strokeDashoffset={circumference * (1 - clamped / 100)}
          transform={`rotate(-90 ${center} ${center})`}
        />
      </svg>
      <div className="ring__center">
        <span className="ring__number">
          {clamped.toFixed(0)}
          <span className="ring__unit">%</span>
        </span>
        {caption ? <span className="ring__caption">{caption}</span> : null}
      </div>
    </div>
  );
}

interface SparklineProps {
  points: number[];
  tone: Tone;
  label: string;
}

/** Fixed 0–100 vertical scale so the shape is comparable across panels. */
export function Sparkline({ points, tone, label }: SparklineProps) {
  const gradientId = useId();
  const width = 260;
  const height = 58;
  const pad = 3;

  if (points.length < 2) {
    return <div className="sparkline sparkline--empty" aria-hidden="true" />;
  }

  const innerWidth = width - pad * 2;
  const innerHeight = height - pad * 2;
  const step = innerWidth / (points.length - 1);
  const coords = points.map((value, index) => {
    const clamped = Math.min(100, Math.max(0, value));
    return {
      x: pad + index * step,
      y: pad + innerHeight - (clamped / 100) * innerHeight,
    };
  });

  const line = coords
    .map((point, index) => `${index === 0 ? 'M' : 'L'}${point.x.toFixed(2)} ${point.y.toFixed(2)}`)
    .join(' ');
  const lastX = (pad + (points.length - 1) * step).toFixed(2);
  const area = `${line} L${lastX} ${height} L${pad} ${height} Z`;

  return (
    <svg
      className={`sparkline sparkline--${tone}`}
      viewBox={`0 0 ${width} ${height}`}
      preserveAspectRatio="none"
      role="img"
      aria-label={label}
    >
      <defs>
        <linearGradient id={gradientId} x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stopColor="currentColor" stopOpacity="0.32" />
          <stop offset="100%" stopColor="currentColor" stopOpacity="0" />
        </linearGradient>
      </defs>
      <path d={area} fill={`url(#${gradientId})`} stroke="none" />
      <path
        d={line}
        className="sparkline__line"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.5"
        vectorEffect="non-scaling-stroke"
        strokeLinejoin="round"
      />
    </svg>
  );
}

/**
 * Small value series with a local min/max range. Used for process memory, where
 * a fixed 0–100 scale would flatten every realistic history into one line.
 */
export function ValueSparkline({
  points,
  tone,
  label,
}: {
  points: number[];
  tone: Tone;
  label: string;
}) {
  const gradientId = useId();
  const width = 260;
  const height = 58;
  const pad = 3;
  if (points.length < 2) {
    return <div className="sparkline sparkline--empty" aria-hidden="true" />;
  }

  let min = Math.min(...points);
  let max = Math.max(...points);
  if (max - min < 0.01) {
    min -= 1;
    max += 1;
  } else {
    const padding = (max - min) * 0.08;
    min -= padding;
    max += padding;
  }
  const innerWidth = width - pad * 2;
  const innerHeight = height - pad * 2;
  const step = innerWidth / (points.length - 1);
  const coords = points.map((value, index) => ({
    x: pad + index * step,
    y: pad + innerHeight - ((value - min) / (max - min)) * innerHeight,
  }));
  const line = coords
    .map((point, index) => `${index === 0 ? 'M' : 'L'}${point.x.toFixed(2)} ${point.y.toFixed(2)}`)
    .join(' ');
  const lastX = (pad + (points.length - 1) * step).toFixed(2);
  const area = `${line} L${lastX} ${height} L${pad} ${height} Z`;

  return (
    <svg
      className={`sparkline sparkline--${tone}`}
      viewBox={`0 0 ${width} ${height}`}
      preserveAspectRatio="none"
      role="img"
      aria-label={label}
    >
      <defs>
        <linearGradient id={gradientId} x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stopColor="currentColor" stopOpacity="0.32" />
          <stop offset="100%" stopColor="currentColor" stopOpacity="0" />
        </linearGradient>
      </defs>
      <path d={area} fill={`url(#${gradientId})`} stroke="none" />
      <path
        d={line}
        className="sparkline__line"
        fill="none"
        stroke="currentColor"
        strokeWidth="1.5"
        vectorEffect="non-scaling-stroke"
        strokeLinejoin="round"
      />
    </svg>
  );
}

/** Caps the rendered columns: a 128-core machine should not cost 128 DOM nodes. */
const MAX_CORE_COLUMNS = 32;

export function CoreBars({ values }: { values: number[] }) {
  const shown = values.slice(0, MAX_CORE_COLUMNS);
  const hidden = values.length - shown.length;

  return (
    <div className="cores">
      <div
        className="cores__track"
        role="img"
        aria-label={`Per-core usage across ${values.length} logical cores`}
      >
        {shown.map((value, index) => (
          <div className="cores__col" key={index} title={`Core ${index}: ${value.toFixed(0)}%`}>
            <div
              className={`cores__bar cores__bar--${usageTone(value)}`}
              style={{ transform: `scaleY(${Math.max(0.02, Math.min(1, value / 100))})` }}
            />
          </div>
        ))}
      </div>
      {hidden > 0 ? <span className="cores__note">+{hidden} cores not shown</span> : null}
    </div>
  );
}
