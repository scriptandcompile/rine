// Faults tab logic: every fault the dispatcher named, in the order the
// dev socket streamed them (issue #29). A stubbed-export fault carries the
// naming fields the registry filled: the DLL, the export, and the registry
// maturity tag of the slot (issue #32).

const FAULT_DISPOSITIONS = {
  '-1': 'Continue Execution',
  '0': 'Continue Search',
  '1': 'Execute Handler',
};

const FAULT_CODES = {
  0x406E0001: 'RINE_UNIMPLEMENTED_EXPORT',
  0xC0000005: 'ACCESS_VIOLATION',
  0x80000002: 'DATATYPE_MISALIGNMENT',
  0x80000003: 'BREAKPOINT',
  0x80000004: 'SINGLE_STEP',
  0xC000001D: 'ILLEGAL_INSTRUCTION',
  0xC0000096: 'PRIVILEGED_INSTRUCTION',
  0xC0000094: 'INTEGER_DIVIDE_BY_ZERO',
  0xC0000095: 'INTEGER_OVERFLOW',
  0xC000008E: 'FLOAT_DIVIDE_BY_ZERO',
  0xC0000091: 'FLOAT_OVERFLOW',
  0xC0000093: 'FLOAT_UNDERFLOW',
  0xC000008F: 'FLOAT_INEXACT_RESULT',
  0xC0000090: 'FLOAT_INVALID_OPERATION',
};

function faultCodeName(code) {
  return FAULT_CODES[code] || `code 0x${BigInt(code).toString(16).toUpperCase()}`;
}

function faultDispositionName(disposition) {
  return FAULT_DISPOSITIONS[String(disposition)] || String(disposition);
}

// One-line summary for the Events tab log, like the other events carry.
function faultDetailLine(record) {
  let line = `code=0x${BigInt(record.exception_code).toString(16).toUpperCase()}  ` +
    `disposition=${faultDispositionName(record.disposition)}  ` +
    `address=${record.fault_address ? hex(record.fault_address) : '0'}`;
  if (record.dll) {
    line += `  slot=${record.dll}!${record.function}  maturity=${record.maturity}`;
  }
  return line;
}

function renderFaultTable() {
  const tbody = document.getElementById('fault-tbody');
  const filterText = (document.getElementById('fault-filter').value || '').toLowerCase();
  const faults = state.fault_records || [];
  document.getElementById('fault-count').textContent = `Faults: ${faults.length}`;

  const filtered = faults.filter(fault => {
    if (!filterText) return true;
    const haystack = [
      faultCodeName(fault.exception_code),
      hex(fault.exception_code),
      faultDispositionName(fault.disposition),
      fault.dll || '',
      fault.function || '',
      fault.maturity || '',
    ]
      .join(' ')
      .toLowerCase();
    return haystack.includes(filterText);
  });

  if (filtered.length === 0) {
    tbody.innerHTML = '<tr><td colspan="6" class="placeholder">No faults recorded…</td></tr>';
    return;
  }

  tbody.innerHTML = filtered
    .map(fault => {
      return `<tr>
        <td>${esc(faultCodeName(fault.exception_code))} ${hex(fault.exception_code)}</td>
        <td>${esc(faultDispositionName(fault.disposition))}</td>
        <td>${fault.fault_address ? hex(fault.fault_address) : '—'}</td>
        <td>${esc(fault.dll || '—')}</td>
        <td>${esc(fault.function || '—')}</td>
        <td>${esc(fault.maturity || '—')}</td>
      </tr>`;
    })
    .join('');
}

function bindFaultUi() {
  document.getElementById('fault-filter').addEventListener('input', renderFaultTable);
}
