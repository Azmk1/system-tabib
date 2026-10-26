import { CoreBars, Ring, Sparkline } from './charts';
import { Panel, Stat } from './Panel';
import { formatBytes, formatPct, usageTone } from '../lib/format';
import type { CpuMetrics, DiskMetrics, MemoryMetrics } from '../lib/types';

export function CpuPanel({ cpu, cpuHistory }: { cpu: CpuMetrics; cpuHistory: number[] }) {
  return (
    <Panel
      title="Processor"
      code="CPU"
      className="panel--cpu"
      meta={<span className="chip">{cpu.coreCount} logical cores</span>}
    >
      <div className="cpu__top">
        <Ring
          value={cpu.totalUsagePct}
          tone={usageTone(cpu.totalUsagePct)}
          label="Total CPU utilisation"
          caption="TOTAL LOAD"
          size={132}
        />
        <div className="cpu__side">
          <Stat label="Model" value={<span className="stat__value--small">{cpu.brand || 'Unknown CPU'}</span>} />
          <div className="stats-row">
            <Stat label="Cores" value={cpu.coreCount} />
            <Stat
              label="Peak core"
              value={formatPct(Math.max(0, ...cpu.perCoreUsagePct))}
              hint="busiest logical core"
            />
          </div>
          <div className="cpu__spark">
            <span className="spark__label">Last {cpuHistory.length} samples · 0–100%</span>
            <Sparkline
              points={cpuHistory}
              tone={usageTone(cpu.totalUsagePct)}
              label="Recent CPU utilisation"
            />
          </div>
        </div>
      </div>
      <CoreBars values={cpu.perCoreUsagePct} />
    </Panel>
  );
}

export function MemoryPanel({ memory, memoryHistory }: { memory: MemoryMetrics; memoryHistory: number[] }) {
  const tone = usageTone(memory.usedPct);
  const swapActive = memory.swapTotalBytes > 0 && memory.swapUsedBytes > 0;

  return (
    <Panel title="Memory" code="RAM" className="panel--memory">
      <div className="memory__headline">
        <div>
          <span className="memory__value">{formatPct(memory.usedPct, 1)}</span>
          <span className="memory__unit">of physical memory in use</span>
        </div>
        <span className={`badge badge--${tone}`}>
          {formatBytes(memory.usedBytes)} / {formatBytes(memory.totalBytes)}
        </span>
      </div>
      <div
        className="meter"
        role="img"
        aria-label={`Memory usage ${memory.usedPct.toFixed(1)} percent`}
      >
        <div
          className={`meter__fill meter__fill--${tone}`}
          style={{ transform: `scaleX(${Math.min(1, memory.usedPct / 100)})` }}
        />
      </div>
      <div className="stats-row">
        <Stat label="Available" value={formatBytes(memory.availableBytes)} hint="ready to allocate" />
        <Stat
          label="Swap"
          value={swapActive ? formatBytes(memory.swapUsedBytes) : 'Idle'}
          hint={memory.swapTotalBytes > 0 ? `of ${formatBytes(memory.swapTotalBytes)}` : 'no swap space'}
        />
      </div>
      <div className="cpu__spark">
        <span className="spark__label">Last {memoryHistory.length} samples · 0–100%</span>
        <Sparkline points={memoryHistory} tone={tone} label="Recent memory utilisation" />
      </div>
    </Panel>
  );
}

export function DiskPanel({ disks }: { disks: DiskMetrics[] }) {
  const fixed = disks.filter((disk) => !disk.removable);
  const removable = disks.filter((disk) => disk.removable);

  return (
    <Panel
      title="Volumes"
      code="DISK"
      className="panel--disk"
      meta={
        <span className="chip">
          {fixed.length} fixed · {removable.length} removable
        </span>
      }
    >
      {disks.length === 0 ? (
        <p className="muted">No volumes reported by the operating system.</p>
      ) : (
        <ul className="disks">
          {[...fixed, ...removable].map((disk) => {
            const usedPct = disk.totalBytes > 0 ? (disk.usedBytes / disk.totalBytes) * 100 : 0;
            const tone = usageTone(usedPct);
            return (
              <li className="disk" key={`${disk.mountPoint}-${disk.label}`}>
                <div className="disk__id">
                  <span className="disk__mount">{disk.mountPoint}</span>
                  <span className="disk__label">{disk.label}</span>
                  <span className="disk__fs">
                    {disk.fileSystem || 'unknown FS'} · {disk.kind}
                    {disk.removable ? ' · removable' : ''}
                  </span>
                </div>
                <div className="disk__usage">
                  <div className="meter meter--sm">
                    <div
                      className={`meter__fill meter__fill--${tone}`}
                      style={{ transform: `scaleX(${Math.min(1, usedPct / 100)})` }}
                    />
                  </div>
                  <span className="disk__numbers">
                    <strong>{formatPct(usedPct, 1)}</strong> used · {formatBytes(disk.freeBytes)} free of{' '}
                    {formatBytes(disk.totalBytes)}
                  </span>
                </div>
              </li>
            );
          })}
        </ul>
      )}
      {removable.length > 0 ? (
        <p className="muted muted--xs">Removable volumes are shown but excluded from diagnostics.</p>
      ) : null}
    </Panel>
  );
}
