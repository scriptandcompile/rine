// Calls tab logic: every ApiCall event the recording wrapper streamed, in
// socket order (issue #47). A row's thread id is the number the Threads tab
// keys its rows by, so the two tabs join on one number.

function renderCallsTable() {
  const tbody = document.getElementById('call-tbody');
  const filterText = (document.getElementById('call-filter').value || '').toLowerCase();
  const calls = state.calls || [];
  document.getElementById('call-count').textContent = `Calls: ${calls.length}`;

  const filtered = calls.filter(call => {
    if (!filterText) return true;
    const haystack = [
      call.dll,
      call.name,
      call.maturity,
      String(call.thread_id),
      call.args.map(a => hex(a)).join(' '),
      call.retval == null ? '' : hex(call.retval),
    ]
      .join(' ')
      .toLowerCase();
    return haystack.includes(filterText);
  });

  if (filtered.length === 0) {
    tbody.innerHTML = '<tr><td colspan="6" class="placeholder">No matching calls…</td></tr>';
    return;
  }

  tbody.innerHTML = filtered
    .map(call => `<tr>
      <td>${call.thread_id}</td>
      <td>${esc(call.dll)}</td>
      <td>${esc(call.name)}</td>
      <td>${esc(call.maturity)}</td>
      <td>${call.args.map(a => hex(a)).join(', ')}</td>
      <td>${call.retval == null ? '—' : hex(call.retval)}</td>
    </tr>`)
    .join('');
}

function bindCallsUi() {
  document.getElementById('call-filter').addEventListener('input', renderCallsTable);
}
