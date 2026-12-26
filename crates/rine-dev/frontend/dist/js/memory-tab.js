// Memory tab logic (formatting, rendering, export, and state hydration).
// The live region rows come from the region-map answer the dashboard
// queries over the dev connection (issue #76, roadmap R8e); the bytes
// lane stays file-backed behind the `MemorySnapshotReady` paths.

function toBigInt(n) {
  try {
    return typeof n === 'bigint' ? n : BigInt(n);
  } catch {
    return 0n;
  }
}

function formatBytesHuman(n) {
  const units = ['bytes', 'Kb', 'Mb', 'Gb', 'Tb', 'Pb'];
  let value = Number(toBigInt(n));
  if (!Number.isFinite(value) || value < 0) value = 0;

  let unitIndex = 0;
  while (value >= 1024 && unitIndex < units.length - 1) {
    value /= 1024;
    unitIndex += 1;
  }

  if (unitIndex === 0) {
    return `${Math.round(value)} bytes`;
  }

  const digits = value >= 10 ? 1 : 2;
  return `${value.toFixed(digits)} ${units[unitIndex]}`;
}

function formatBytesGrouped(n) {
  const bytes = toBigInt(n);
  return bytes.toString().replace(/\B(?=(\d{3})+(?!\d))/g, ',');
}

function formatBytesDetailed(n) {
  const bytes = toBigInt(n);
  return `${formatBytesGrouped(bytes)} bytes, ${formatBytesHuman(bytes)}`;
}

function formatBytesWithParens(n) {
  const bytes = toBigInt(n);
  return `${formatBytesGrouped(bytes)} bytes (${formatBytesHuman(bytes)})`;
}

// The answer's live region rows, ordered the way the answer names them:
// every row is a region the run holds right now (issue #76, roadmap R8e).
function liveRegionRows() {
  const answer = state.memory_answer;
  if (!answer) {
    return [];
  }
  return answer.rows
    .slice()
    .sort((a, b) => Number(a.address) - Number(b.address));
}

const LIVE_REGION_STATUS = 'Live';

function buildMemoryDumpData() {
  const status = state.exited == null
    ? 'running'
    : (state.exitCode == null ? 'crashed_or_disconnected' : 'exited');

  const answer = state.memory_answer;
  const regions = liveRegionRows().map(r => ({
    address: r.address,
    address_hex: hex(r.address),
    size: r.size,
    size_human: formatBytesHuman(r.size),
    source: r.source,
    status: LIVE_REGION_STATUS,
  }));

  return {
    generated_at: new Date().toISOString(),
    process_status: status,
    process_exit_code: state.exitCode,
    region_map: answer ? {
      format: answer.format,
      pid: answer.pid,
      cap: answer.cap,
      total_rows: answer.total_rows,
      total_bytes: answer.total_bytes,
    } : null,
    regions,
  };
}

function buildMemoryTextDump() {
  const dump = buildMemoryDumpData();
  const lines = [];
  lines.push('RINE MEMORY MAP DUMP');
  lines.push(`Generated: ${dump.generated_at}`);
  lines.push(`Status: ${dump.process_status}`);
  lines.push(`Exit Code: ${dump.process_exit_code == null ? 'n/a' : dump.process_exit_code}`);
  if (dump.region_map) {
    lines.push(`Format: ${dump.region_map.format}`);
    lines.push(`Run PID: ${dump.region_map.pid}`);
    lines.push(`Regions: ${dump.region_map.total_rows} live`);
    lines.push(`Total Bytes: ${formatBytesDetailed(dump.region_map.total_bytes)}`);
  }
  lines.push('');
  lines.push('Memory Regions');
  lines.push('Address | Size | Source | Status');
  lines.push('------- | ---- | ------ | ------');

  for (const region of dump.regions) {
    lines.push(`${region.address_hex} | ${formatBytesGrouped(region.size)} bytes (${region.size_human}) | ${region.source} | ${region.status}`);
  }

  return lines.join('\n');
}

function memoryDumpTimestamp() {
  return new Date().toISOString().replace(/[:]/g, '-').replace(/\..+$/, '');
}

async function saveMemoryDumpWithDialog(suggestedName, content) {
  try {
    const savedPath = await invoke('save_memory_dump', {
      suggestedName,
      content,
    });
    if (!savedPath) {
      return;
    }
    const note = document.getElementById('memory-final-note');
    if (note) {
      note.textContent = `Memory dump saved to ${savedPath}`;
    }
  } catch (err) {
    console.error('Failed to save memory dump:', err);
  }
}

async function exportMemoryJson() {
  const dump = buildMemoryDumpData();
  await saveMemoryDumpWithDialog(
    `rine-memory-map-${memoryDumpTimestamp()}.json`,
    JSON.stringify(dump, null, 2)
  );
}

async function exportMemoryText() {
  await saveMemoryDumpWithDialog(
    `rine-memory-map-${memoryDumpTimestamp()}.txt`,
    buildMemoryTextDump()
  );
}

function renderMemorySummary() {
  const el = document.getElementById('memory-summary');
  const answer = state.memory_answer;

  if (!answer || answer.total_rows === 0) {
    el.innerHTML = '<div class="placeholder">No memory activity yet…</div>';
    return;
  }

  // The manifest fields the tab names — format, pid, region count, total
  // bytes (issue #76, roadmap R8e) — all spell out of the answer.
  const capNote = answer.total_rows > answer.rows.length
    ? ` answer capped at ${answer.cap}`
    : '';
  el.innerHTML = [
    `<div class="memory-stat"><span class="memory-stat-label">Format</span><span class="memory-stat-value">${esc(answer.format)}</span></div>`,
    `<div class="memory-stat"><span class="memory-stat-label">Run PID</span><span class="memory-stat-value">${answer.pid}</span></div>`,
    `<div class="memory-stat"><span class="memory-stat-label">Regions</span><span class="memory-stat-value">${answer.total_rows} live${capNote}</span></div>`,
    `<div class="memory-stat"><span class="memory-stat-label">Total Bytes</span><span class="memory-stat-value">${formatBytesWithParens(answer.total_bytes)}</span></div>`,
  ].join('');
}

function renderMemoryTable() {
  const tbody = document.getElementById('memory-tbody');
  const filterText = (document.getElementById('memory-filter').value || '').toLowerCase();

  const rows = liveRegionRows().filter(r => {
    if (!filterText) return true;
    return (
      hex(r.address).toLowerCase().includes(filterText)
      || String(r.size).toLowerCase().includes(filterText)
      || String(r.source || '').toLowerCase().includes(filterText)
    );
  });

  if (rows.length === 0) {
    tbody.innerHTML = '<tr><td colspan="4" class="placeholder">No matching memory regions</td></tr>';
    return;
  }

  // Every row the answer carries is a live region of the run: the answer
  // drops a row the moment the run frees its bytes.
  tbody.innerHTML = rows.map(r =>
    `<tr>
      <td>${hex(r.address)}</td>
      <td>${formatBytesWithParens(r.size)}</td>
      <td>${esc(r.source)}</td>
      <td class="status-open">${LIVE_REGION_STATUS}</td>
    </tr>`
  ).join('');
}

function renderFinalMemoryMapping() {
  const wrap = document.getElementById('memory-final-wrap');
  const title = document.getElementById('memory-final-title');
  const note = document.getElementById('memory-final-note');

  if (state.exited == null) {
    wrap.hidden = true;
    return;
  }

  const crashed = state.exitCode == null;
  title.textContent = crashed ? 'Crash/Disconnect Memory Mapping' : 'Final Memory Mapping';
  if (!note.textContent || !note.textContent.startsWith('Memory dump saved to ')) {
    note.textContent = crashed
    ? 'Process disconnected unexpectedly. This snapshot shows the last known complete memory map.'
    : `Process exited with code ${state.exitCode}. Snapshot frozen at exit.`;
  }
  wrap.hidden = false;
}

function formatSnapshotRegionLabel(region, index) {
  const source = region.source || 'Unknown';
  return `${index + 1}. ${hex(region.address)} | ${formatBytesWithParens(region.size)} | ${source}`;
}

const SNAPSHOT_MAX_RENDER_BYTES = 2048;

// The width of a rendered line. A field's bytes sit on a line multiple of
// this, and an off-window field anchors its chunk there (issue #101,
// roadmap R11b).
const SNAPSHOT_LINE_WIDTH = 16;

// The window of region-relative bytes the hex view holds right now: where
// the fetched chunk starts in the region and how many of its bytes landed
// on the grid. All offsets in the viewer — byte cells, line spans, field
// descriptors — live in this one region-relative space (issue #101,
// roadmap R11b).
const snapshotRenderWindow = { anchor: 0, length: 0 };

const snapshotHexSelection = {
  mode: null,
  offset: null,
  lineStart: null,
  lineEnd: null,
};

function resetSnapshotHexSelection() {
  snapshotHexSelection.mode = null;
  snapshotHexSelection.offset = null;
  snapshotHexSelection.lineStart = null;
  snapshotHexSelection.lineEnd = null;
}

// The field row the pointer is over, and the field a click selected: both
// name a row of the current region's field map, and both drive the hex
// view's existing selection rather than a second highlight mechanism
// (issue #101, roadmap R11b).
const snapshotFieldSelection = { offset: null, size: null };
let snapshotHoveredFieldKey = null;
let snapshotHoverPriorSelection = null;
let snapshotFieldHighlightSeq = 0;

function resetSnapshotFieldSelection() {
  snapshotFieldSelection.offset = null;
  snapshotFieldSelection.size = null;
  snapshotHoveredFieldKey = null;
  snapshotHoverPriorSelection = null;
}

// A field row spells the clicked field's descriptor, and the class it
// carries keeps that selection lit across re-renders of the list.
function snapshotFieldSelected(offset, size) {
  return snapshotFieldSelection.offset === offset && snapshotFieldSelection.size === size;
}

function escapeHtmlChar(ch) {
  if (ch === '&') return '&amp;';
  if (ch === '<') return '&lt;';
  if (ch === '>') return '&gt;';
  return ch;
}

// The grid's byte cells carry region-relative offsets, and a chunk anchored
// elsewhere in the region carries them relative to the region's start as
// well, so a field descriptor and a byte cell agree on one offset space
// (issue #101, roadmap R11b).
function renderSnapshotGridHtml(bytes, startAddress, anchorOffset = 0) {
  const rows = [];
  const width = SNAPSHOT_LINE_WIDTH;
  for (let i = 0; i < bytes.length; i += width) {
    const chunk = bytes.slice(i, i + width);
    const lineStart = anchorOffset + i;
    const lineEnd = anchorOffset + i + chunk.length - 1;
    const address = hex(startAddress + anchorOffset + i);
    const hexCells = [];
    const asciiCells = [];

    for (let j = 0; j < width; j += 1) {
      if (j < chunk.length) {
        const byte = chunk[j];
        const offset = anchorOffset + i + j;
        const printable = byte >= 32 && byte <= 126 ? String.fromCharCode(byte) : '.';
        hexCells.push(`<span class="memory-byte-cell" data-byte-offset="${offset}">${byte.toString(16).padStart(2, '0')}</span>`);
        asciiCells.push(`<span class="memory-byte-cell" data-byte-offset="${offset}">${escapeHtmlChar(printable)}</span>`);
      } else {
        hexCells.push('<span class="memory-byte-cell memory-byte-empty">&nbsp;&nbsp;</span>');
        asciiCells.push('<span class="memory-byte-cell memory-byte-empty">&nbsp;</span>');
      }
    }

    rows.push(`
      <div class="memory-hex-row" data-line-start="${lineStart}" data-line-end="${lineEnd}">
        <div class="memory-addr-cell" data-line-start="${lineStart}" data-line-end="${lineEnd}">${address}</div>
        <div class="memory-hex-cells">${hexCells.join(' ')}</div>
        <div class="memory-ascii-cells">${asciiCells.join('')}</div>
        <div class="memory-reserved-space"></div>
      </div>
    `);
  }

  return `
    <div class="memory-hex-grid">
      <div class="memory-hex-header">
        <div>Address</div>
        <div>Hex Data</div>
        <div>ASCII</div>
        <div></div>
      </div>
      <div class="memory-hex-rows">
        ${rows.join('')}
      </div>
    </div>
  `;
}

function applySnapshotSelectionClasses() {
  const hexView = document.getElementById('memory-hex-view');
  if (!hexView) return;

  hexView.querySelectorAll('.memory-byte-selected, .memory-line-selected, .memory-addr-selected').forEach(el => {
    el.classList.remove('memory-byte-selected', 'memory-line-selected', 'memory-addr-selected');
  });

  if (snapshotHexSelection.mode === 'byte' && snapshotHexSelection.offset != null) {
    const offset = String(snapshotHexSelection.offset);
    hexView.querySelectorAll(`[data-byte-offset="${offset}"]`).forEach(el => {
      el.classList.add('memory-byte-selected');
    });
    return;
  }

  if (snapshotHexSelection.mode === 'line' && snapshotHexSelection.lineStart != null && snapshotHexSelection.lineEnd != null) {
    const start = snapshotHexSelection.lineStart;
    const end = snapshotHexSelection.lineEnd;
    hexView.querySelectorAll('[data-byte-offset]').forEach(el => {
      const value = Number(el.dataset.byteOffset);
      if (value >= start && value <= end) {
        el.classList.add('memory-line-selected');
      }
    });

    hexView.querySelectorAll('.memory-addr-cell').forEach(el => {
      const rowStart = Number(el.dataset.lineStart);
      const rowEnd = Number(el.dataset.lineEnd);
      // A line whose span intersects the selection marks its address:
      // a click selects exactly one line, and a field's range covers
      // every line it spans (issue #101, roadmap R11b).
      if (rowStart <= end && rowEnd >= start) {
        el.classList.add('memory-addr-selected');
      }
    });
  }
}

function handleSnapshotHexClick(event) {
  const rawTarget = event.target;
  const target = rawTarget instanceof HTMLElement
    ? rawTarget
    : (rawTarget && rawTarget.parentElement instanceof HTMLElement ? rawTarget.parentElement : null);
  if (!target) return;

  const addr = target.closest('.memory-addr-cell');
  if (addr instanceof HTMLElement) {
    snapshotHexSelection.mode = 'line';
    snapshotHexSelection.offset = null;
    snapshotHexSelection.lineStart = Number(addr.dataset.lineStart);
    snapshotHexSelection.lineEnd = Number(addr.dataset.lineEnd);
    applySnapshotSelectionClasses();
    return;
  }

  const byte = target.closest('.memory-byte-cell[data-byte-offset]');
  if (byte instanceof HTMLElement) {
    snapshotHexSelection.mode = 'byte';
    snapshotHexSelection.offset = Number(byte.dataset.byteOffset);
    snapshotHexSelection.lineStart = null;
    snapshotHexSelection.lineEnd = null;
    applySnapshotSelectionClasses();
  }
}

async function loadSnapshotMetaAndRegions() {
  if (!state.memory_snapshot || !state.memory_snapshot.json_path) {
    return;
  }

  try {
    const meta = await invoke('load_memory_snapshot_meta', {
      jsonPath: state.memory_snapshot.json_path,
    });
    state.memory_snapshot_meta = meta;

    const viewer = document.getElementById('memory-snapshot-viewer');
    const regionSelect = document.getElementById('memory-snapshot-region');
    const hexView = document.getElementById('memory-hex-view');
    const regions = Array.isArray(meta.regions) ? meta.regions : [];

    regionSelect.innerHTML = regions.map((r, i) =>
      `<option value="${i}">${esc(formatSnapshotRegionLabel(r, i))}</option>`
    ).join('');

    if (regions.length > 0) {
      viewer.hidden = false;
      regionSelect.value = '0';
      resetSnapshotFieldSelection();
      resetSnapshotHexSelection();
      loadSnapshotHexChunk();
    } else {
      viewer.hidden = true;
      hexView.textContent = 'No snapshot regions available.';
    }
  } catch (err) {
    console.error('Failed to load snapshot metadata:', err);
  }
}

// `anchor` names the region-relative offset the fetched chunk starts at:
// a plain load starts at the region's beginning, and an off-window field
// anchors the chunk on its line-aligned offset through the bytes lane
// (issue #101, roadmap R11b).
async function loadSnapshotHexChunk(anchor = 0) {
  const hexView = document.getElementById('memory-hex-view');
  const regionSelect = document.getElementById('memory-snapshot-region');

  if (!state.memory_snapshot_meta || !Array.isArray(state.memory_snapshot_meta.regions)) {
    hexView.textContent = 'No snapshot metadata loaded.';
    return;
  }

  const idx = Number(regionSelect.value || 0);
  const region = state.memory_snapshot_meta.regions[idx];
  applySnapshotFieldMap(null);
  if (!region) {
    hexView.innerHTML = '<div class="memory-hex-empty">No region selected.</div>';
    resetSnapshotHexSelection();
    return;
  }

  const totalLength = Math.max(0, Number(region.size || 0));
  if (totalLength <= 0) {
    hexView.innerHTML = '<div class="memory-hex-empty">Region is empty.</div>';
    resetSnapshotHexSelection();
    snapshotRenderWindow.anchor = 0;
    snapshotRenderWindow.length = 0;
    return;
  }

  const lineAnchor = Math.floor((Number(anchor) || 0) / SNAPSHOT_LINE_WIDTH) * SNAPSHOT_LINE_WIDTH;
  const displayLength = Math.max(0, Math.min(totalLength - lineAnchor, SNAPSHOT_MAX_RENDER_BYTES));
  const truncated = totalLength > displayLength;
  hexView.innerHTML = '<div class="memory-hex-empty">Loading snapshot preview…</div>';

  try {
    const chunk = await invoke('read_memory_snapshot_chunk', {
      binPath: state.memory_snapshot.bin_path,
      offset: Number(region.file_offset || 0) + lineAnchor,
      length: displayLength,
    });

    const metaCard = `
      <div class="memory-info-card">
        <div class="memory-info-item">
          <span class="memory-info-label">Region:</span>
          <span class="memory-info-value">${esc(hex(region.address))}</span>
        </div>
        <div class="memory-info-item">
          <span class="memory-info-label">Size:</span>
          <span class="memory-info-value">${esc(formatBytesWithParens(region.size))}</span>
        </div>
        <div class="memory-info-item">
          <span class="memory-info-label">Source:</span>
          <span class="memory-info-value">${esc(region.source || 'Unknown')}</span>
        </div>
        ${truncated ? `<div class="memory-info-note">Previewing ${esc(formatBytesGrouped(displayLength))} of ${esc(formatBytesGrouped(totalLength))} bytes to keep the viewer responsive.</div>` : ''}
      </div>
    `;
    const viewer = document.getElementById('memory-snapshot-viewer');
    const toolbar = viewer.querySelector('.memory-snapshot-toolbar');
    const metaPlaceholder = viewer.querySelector('.memory-info-card') || null;
    if (metaPlaceholder) {
      metaPlaceholder.remove();
    }
    if (toolbar) {
      toolbar.insertAdjacentHTML('afterend', metaCard);
    }

    snapshotRenderWindow.anchor = lineAnchor;
    snapshotRenderWindow.length = chunk.length;
    hexView.innerHTML = renderSnapshotGridHtml(chunk, Number(region.address || 0), lineAnchor);
    applySnapshotFieldMap(region);
    // A re-anchored grid re-lights the selection it lands on: the field
    // whose fetch anchored the chunk lights as its bytes come into view.
    applySnapshotSelectionClasses();
  } catch (err) {
    console.error('Failed to read snapshot chunk:', err);
    snapshotRenderWindow.anchor = 0;
    snapshotRenderWindow.length = 0;
    resetSnapshotHexSelection();
    hexView.innerHTML = `<div class="memory-hex-empty">Failed to read snapshot chunk: ${esc(String(err))}</div>`;
  }
}

// The field map the manifest row named for this region (issue #100,
// roadmap R11a): a list of the field names beside the hex grid. Hovering a
// row lights the bytes that field names in the hex and ASCII columns, and
// clicking one keeps the highlight after the pointer leaves — the rows
// drive the hex view's existing selection classes, and a field whose bytes
// sit past the fetched window re-anchors the grid first (issue #101,
// roadmap R11b).
function applySnapshotFieldMap(region) {
  const panel = document.getElementById('memory-field-map');
  if (!panel) return;
  const rows = region && Array.isArray(region.field_map) ? region.field_map : [];
  if (rows.length === 0) {
    panel.hidden = true;
    panel.innerHTML = '';
    return;
  }
  panel.hidden = false;
  panel.innerHTML = `
    <div class="memory-field-map-title">Fields</div>
    <ul class="memory-field-map-list">
      ${rows
        .map((row) => {
          const offset = Number(row.offset || 0);
          const size = Number(row.size || 0);
          const selected = snapshotFieldSelected(offset, size)
            ? ' memory-field-map-selected'
            : '';
          return `
        <li class="memory-field-map-row${selected}"
            data-field-offset="${offset}"
            data-field-size="${size}">
          <span class="memory-field-map-name">${esc(row.name)}</span>
          <span class="memory-field-map-range">+0x${offset.toString(16)} · 0x${size.toString(16)} bytes</span>
        </li>`;
        })
        .join('')}
    </ul>
  `;
}

// One field row's identity, keyed on the descriptor the row carries: a
// re-rendered list still spells the hovered row under the same key.
function snapshotFieldKey(row) {
  return `${row.dataset.fieldOffset}:${row.dataset.fieldSize}`;
}

function snapshotFieldRowFromEvent(event) {
  const target = event.target;
  if (!(target instanceof Element)) return null;
  return target.closest('.memory-field-map-row');
}

// The field's bytes light through the hex view's line selection: the byte
// cells whose region-relative offsets fall in the descriptor's range, in
// both columns, plus the line and address marking line selection gives.
// The selection state moves with the newest hover, before any off-window
// fetch: a grid that fetch lands re-lights the current selection, so an
// in-flight fetch cannot strand a newer hover's grid without it.
async function highlightSnapshotField(offset, size) {
  const seq = ++snapshotFieldHighlightSeq;
  // A field naming no bytes lights nothing: with no line range spelled,
  // the line-selection branch finds nothing to mark, addresses included.
  const empty = !(Number(size) > 0);
  snapshotHexSelection.mode = 'line';
  snapshotHexSelection.offset = null;
  snapshotHexSelection.lineStart = empty ? null : offset;
  snapshotHexSelection.lineEnd = empty ? null : offset + Number(size) - 1;
  applySnapshotSelectionClasses();
  await ensureSnapshotFieldWindow(offset);
  if (seq !== snapshotFieldHighlightSeq) return;
  applySnapshotSelectionClasses();
}

// A field whose offset falls outside the fetched 2048-byte window fetches
// a chunk anchored at its line-aligned offset through the bytes lane,
// re-rendering the grid before it lights (issue #101, roadmap R11b).
async function ensureSnapshotFieldWindow(offset) {
  const windowEnd = snapshotRenderWindow.anchor + snapshotRenderWindow.length;
  if (offset >= snapshotRenderWindow.anchor && offset < windowEnd) return;
  const lineAligned = Math.floor(offset / SNAPSHOT_LINE_WIDTH) * SNAPSHOT_LINE_WIDTH;
  await loadSnapshotHexChunk(lineAligned);
}

function handleSnapshotFieldHoverIn(event) {
  const row = snapshotFieldRowFromEvent(event);
  if (!row) return;
  const key = snapshotFieldKey(row);
  if (key === snapshotHoveredFieldKey) return;
  if (snapshotHoveredFieldKey === null) {
    // A hover overlays the hex view's selection: the byte or line the grid
    // already holds comes back when the hover leaves, unless a field row
    // click has pinned a selection behind the hover (issue #101).
    snapshotHoverPriorSelection = {
      mode: snapshotHexSelection.mode,
      offset: snapshotHexSelection.offset,
      lineStart: snapshotHexSelection.lineStart,
      lineEnd: snapshotHexSelection.lineEnd,
    };
  }
  snapshotHoveredFieldKey = key;
  // The pointer handler does not await: the selection state and sequence
  // counter inside the highlight let the newest hover win, and a grid an
  // off-window fetch lands re-lights whatever selection is current.
  highlightSnapshotField(Number(row.dataset.fieldOffset), Number(row.dataset.fieldSize));
}

function handleSnapshotFieldHoverOut(event) {
  const row = snapshotFieldRowFromEvent(event);
  if (!row || snapshotFieldKey(row) !== snapshotHoveredFieldKey) return;
  if (event.relatedTarget instanceof Node && row.contains(event.relatedTarget)) return;
  snapshotHoveredFieldKey = null;
  if (snapshotFieldSelection.offset != null) {
    // Moving off a hovered row uncovers the clicked field's highlight.
    snapshotHoverPriorSelection = null;
    highlightSnapshotField(snapshotFieldSelection.offset, snapshotFieldSelection.size);
  } else {
    // Moving off uncovers what the hover overlaid: a byte or line the grid
    // already selected comes back, and an abandoned field's bytes stay dark
    // because the aborted hover left its selection behind.
    snapshotFieldHighlightSeq += 1;
    restoreSnapshotHoverPriorSelection();
  }
}

function restoreSnapshotHoverPriorSelection() {
  if (snapshotHoverPriorSelection) {
    snapshotHexSelection.mode = snapshotHoverPriorSelection.mode;
    snapshotHexSelection.offset = snapshotHoverPriorSelection.offset;
    snapshotHexSelection.lineStart = snapshotHoverPriorSelection.lineStart;
    snapshotHexSelection.lineEnd = snapshotHoverPriorSelection.lineEnd;
    snapshotHoverPriorSelection = null;
  } else {
    resetSnapshotHexSelection();
  }
  applySnapshotSelectionClasses();
}

function handleSnapshotFieldSelect(event) {
  const row = snapshotFieldRowFromEvent(event);
  if (!row) return;
  snapshotFieldSelection.offset = Number(row.dataset.fieldOffset);
  snapshotFieldSelection.size = Number(row.dataset.fieldSize);
  markSnapshotFieldRows();
  highlightSnapshotField(snapshotFieldSelection.offset, snapshotFieldSelection.size);
}

function markSnapshotFieldRows() {
  const panel = document.getElementById('memory-field-map');
  if (!panel) return;
  panel.querySelectorAll('.memory-field-map-row').forEach(row => {
    const selected = snapshotFieldSelected(
      Number(row.dataset.fieldOffset),
      Number(row.dataset.fieldSize),
    );
    row.classList.toggle('memory-field-map-selected', selected);
  });
}

// The region-map answer the backend read off the dev connection (issue
// #76, roadmap R8e): the live rows and manifest fields the memory tab
// renders, restated each time an answer arrives.
function handleRegionMapAnswer(answer) {
  state.memory_answer = answer;
  renderMemorySummary();
  renderMemoryTable();
  renderSnapshotCaptureNote();
}

// The fields the tab names beside the bytes lane: the snapshot note
// reads its region count and total bytes from the answer, not from the
// snapshot event or the manifest file. The counts are the last live answer,
// not the frozen snapshot's own rows: label them as answered.
function renderSnapshotCaptureNote() {
  const note = document.getElementById('memory-final-note');
  if (!note || !state.memory_snapshot || !state.memory_answer) {
    return;
  }
  // The numbers spell what the region map answered, not what the manifest
  // file froze: the last answer the run gave before it wrote the files.
  note.textContent = `Snapshot captured: the region map answered ${state.memory_answer.total_rows} live regions, ${formatBytesWithParens(state.memory_answer.total_bytes)}.`;
}

function handleMemoryEvent(event) {
  switch (event.type) {
    case 'MemorySnapshotReady':
      // The bytes lane stays file-backed: this row names the manifest and
      // blob paths the hex viewer keeps reading in chunks.
      state.memory_snapshot = {
        json_path: event.json_path,
        bin_path: event.bin_path,
      };
      renderFinalMemoryMapping();
      renderSnapshotCaptureNote();
      loadSnapshotMetaAndRegions();
      return true;
    default:
      return false;
  }
}

function hydrateMemoryState(snap) {
  if (snap.memory_answer) {
    state.memory_answer = snap.memory_answer;
  }
  if (snap.memory_snapshot) {
    state.memory_snapshot = snap.memory_snapshot;
    loadSnapshotMetaAndRegions();
  }
}

function bindMemoryUi() {
  document.querySelectorAll('.memory-subtab').forEach(btn => {
    btn.addEventListener('click', () => {
      document.querySelectorAll('.memory-subtab').forEach(b => b.classList.remove('active'));
      document.querySelectorAll('.memory-panel').forEach(panel => panel.classList.remove('active'));
      btn.classList.add('active');
      document.getElementById(`memory-panel-${btn.dataset.memoryTab}`).classList.add('active');
    });
  });

  document.getElementById('memory-filter').addEventListener('input', renderMemoryTable);
  document.getElementById('memory-export-json').addEventListener('click', exportMemoryJson);
  document.getElementById('memory-export-text').addEventListener('click', exportMemoryText);
  document.getElementById('memory-snapshot-region').addEventListener('change', () => {
    // A new region's grid starts with no selection: the field selection and
    // the hex selection ride the previous region, not this one.
    resetSnapshotFieldSelection();
    resetSnapshotHexSelection();
    loadSnapshotHexChunk();
  });
  document.getElementById('memory-hex-view').addEventListener('click', handleSnapshotHexClick);
  // The field list hovers and clicks through delegation onto the panel:
  // re-rendering the list between regions keeps these listeners (issue
  // #101, roadmap R11b).
  const fieldMapPanel = document.getElementById('memory-field-map');
  fieldMapPanel.addEventListener('mouseover', handleSnapshotFieldHoverIn);
  fieldMapPanel.addEventListener('mouseout', handleSnapshotFieldHoverOut);
  fieldMapPanel.addEventListener('click', handleSnapshotFieldSelect);
}
