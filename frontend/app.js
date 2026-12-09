const invoke = window.__TAURI__?.core?.invoke;

const state = {
  folders: [],
  groups: [],
  scannedFiles: 0,
  housekeepingFolders: [],
  housekeepingCandidates: [],
  ollamaModels: [],
  ollamaModelsLoaded: false,
  history: [],
  historyPeriod: 'month',
  scanPaused: false,
  scanCancelling: false,
  busy: false,
};

const $ = (selector) => document.querySelector(selector);
let scanProgressPolling = false;
const folderList = $('#folder-list');
const emptyFolders = $('#empty-folders');
const scanButton = $('#scan-button');
const scanButtonLabel = $('#scan-button-label');
const scanStatus = $('#scan-status');
const results = $('#results');
const groupsElement = $('#duplicate-groups');
const cleanupBar = $('#cleanup-bar');
const housekeepingFoldersElement = $('#housekeeping-folders');

function formatBytes(bytes) {
  if (bytes < 1024) return `${bytes} B`;
  const units = ['KB', 'MB', 'GB', 'TB'];
  let value = bytes;
  let unit = -1;
  do {
    value /= 1024;
    unit += 1;
  } while (value >= 1024 && unit < units.length - 1);
  return `${value.toFixed(value < 10 ? 1 : 0)} ${units[unit]}`;
}

function formatDate(timestamp) {
  if (!timestamp) return 'Date unavailable';
  return new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' }).format(new Date(timestamp * 1000));
}

function renderFolders() {
  folderList.replaceChildren();
  emptyFolders.hidden = state.folders.length > 0;
  folderList.append(emptyFolders);
  $('#choose-folders').disabled = state.busy || !invoke;
  for (const path of state.folders) {
    const row = document.createElement('div');
    row.className = 'folder-row';
    const symbol = document.createElement('span');
    symbol.className = 'folder-symbol';
    symbol.textContent = '▱';
    symbol.setAttribute('aria-hidden', 'true');
    const pathLabel = document.createElement('span');
    pathLabel.className = 'folder-path';
    pathLabel.textContent = path;
    pathLabel.title = path;
    const remove = document.createElement('button');
    remove.className = 'remove-folder';
    remove.type = 'button';
    remove.textContent = '×';
    remove.disabled = state.busy;
    remove.setAttribute('aria-label', `Remove ${path}`);
    remove.addEventListener('click', () => {
      state.folders = state.folders.filter((folder) => folder !== path);
      renderFolders();
    });
    row.append(symbol, pathLabel, remove);
    folderList.append(row);
  }
  scanButton.disabled = !invoke || state.folders.length === 0 || state.busy;
  renderOllamaControls();
}

function renderHousekeepingFolders() {
  housekeepingFoldersElement.replaceChildren();
  for (const path of state.housekeepingFolders) {
    const row = document.createElement('div');
    row.className = 'folder-row';
    const pathLabel = document.createElement('span');
    pathLabel.className = 'folder-path';
    pathLabel.textContent = path;
    pathLabel.title = path;
    const remove = document.createElement('button');
    remove.className = 'remove-folder';
    remove.type = 'button';
    remove.textContent = '×';
    remove.disabled = state.busy;
    remove.setAttribute('aria-label', `Remove ${path} from cleanup scan`);
    remove.addEventListener('click', () => {
      state.housekeepingFolders = state.housekeepingFolders.filter((folder) => folder !== path);
      renderHousekeepingFolders();
    });
    row.append(pathLabel, remove);
    housekeepingFoldersElement.append(row);
  }
  $('#add-housekeeping-folders').disabled = state.busy || !invoke;
  $('#scan-housekeeping').disabled = state.busy || !invoke;
}

function selectedOllamaModels() {
  const models = new Map(state.ollamaModels.map((model) => [model.name, model]));
  return [...document.querySelectorAll('.ollama-model-checkbox:checked')]
    .map((checkbox) => models.get(checkbox.value))
    .filter(Boolean);
}

function updateOllamaSelection() {
  const selected = selectedOllamaModels();
  const size = selected.reduce((total, model) => total + model.size, 0);
  $('#ollama-selection-count').textContent =
    `${selected.length} models selected · ${formatBytes(size)} listed size`;
  $('#delete-ollama-models').disabled = state.busy || selected.length === 0 || !invoke;
  document.querySelectorAll('.ollama-model-checkbox').forEach((checkbox) => {
    checkbox.disabled = state.busy;
  });
}

function renderOllamaControls() {
  $('#scan-ollama-models').disabled = state.busy || !invoke;
  updateOllamaSelection();
}

function renderOllamaModels() {
  const container = $('#ollama-model-list');
  container.replaceChildren();
  $('#ollama-results').hidden = !state.ollamaModelsLoaded;
  $('#no-ollama-models').hidden = state.ollamaModels.length > 0;
  const totalSize = state.ollamaModels.reduce((total, model) => total + model.size, 0);
  $('#ollama-summary').textContent =
    `${state.ollamaModels.length} ${state.ollamaModels.length === 1 ? 'model' : 'models'} · ${formatBytes(totalSize)} listed size`;

  for (const model of state.ollamaModels) {
    const row = document.createElement('article');
    row.className = 'housekeeping-candidate ollama-model-row';
    const checkbox = document.createElement('input');
    checkbox.type = 'checkbox';
    checkbox.className = 'ollama-model-checkbox';
    checkbox.value = model.name;
    checkbox.setAttribute('aria-label', `Select Ollama model ${model.name} for permanent deletion`);
    checkbox.addEventListener('change', updateOllamaSelection);

    const content = document.createElement('div');
    content.className = 'housekeeping-candidate-content';
    const header = document.createElement('div');
    header.className = 'housekeeping-candidate-header';
    const title = document.createElement('span');
    title.className = 'housekeeping-candidate-title';
    title.textContent = model.name;
    const category = document.createElement('span');
    category.className = 'housekeeping-category';
    category.textContent = formatBytes(model.size);
    header.append(title, category);
    const digest = document.createElement('div');
    digest.className = 'housekeeping-meta';
    digest.textContent = `Digest ${model.digest.slice(0, 12)}`;
    content.append(header, digest);
    row.append(checkbox, content);
    container.append(row);
  }
  $('#ollama-cleanup-bar').hidden = state.ollamaModels.length === 0;
  updateOllamaSelection();
}

function dateKey(date, period) {
  const year = date.getFullYear();
  const month = String(date.getMonth() + 1).padStart(2, '0');
  if (period === 'year') return `${year}`;
  if (period === 'month') return `${year}-${month}`;
  return `${year}-${month}-${String(date.getDate()).padStart(2, '0')}`;
}

function historyBuckets(events, period) {
  const now = new Date();
  const dates = [];
  if (period === 'year') {
    const years = new Set([now.getFullYear()]);
    for (const event of events) years.add(new Date(event.timestampMs).getFullYear());
    for (const year of [...years].sort((left, right) => left - right)) {
      dates.push(new Date(year, 0, 1));
    }
  } else {
    const count = period === 'month' ? 12 : 30;
    for (let offset = count - 1; offset >= 0; offset -= 1) {
      dates.push(period === 'month'
        ? new Date(now.getFullYear(), now.getMonth() - offset, 1)
        : new Date(now.getFullYear(), now.getMonth(), now.getDate() - offset));
    }
  }
  const buckets = dates.map((date) => ({
    key: dateKey(date, period),
    date,
    bytes: 0,
    items: 0,
  }));
  const byKey = new Map(buckets.map((bucket) => [bucket.key, bucket]));
  for (const event of events) {
    const bucket = byKey.get(dateKey(new Date(event.timestampMs), period));
    if (bucket) {
      bucket.bytes += event.bytesMoved;
      bucket.items += event.itemsMoved;
    }
  }
  return buckets;
}

function renderHistoryChart() {
  const container = $('#history-chart');
  container.replaceChildren();
  const buckets = historyBuckets(state.history, state.historyPeriod);
  const maxBytes = buckets.reduce((maximum, bucket) => Math.max(maximum, bucket.bytes), 0);
  const labelFormatter = new Intl.DateTimeFormat(undefined, state.historyPeriod === 'year'
    ? { year: 'numeric' }
    : state.historyPeriod === 'month'
      ? { month: 'short' }
      : { day: 'numeric' });

  for (const bucket of buckets) {
    const column = document.createElement('div');
    column.className = 'chart-column';
    const plot = document.createElement('div');
    plot.className = 'chart-plot';
    const bar = document.createElement('div');
    bar.className = 'chart-bar';
    const height = maxBytes ? Math.max(bucket.bytes ? 4 : 0, (bucket.bytes / maxBytes) * 100) : 0;
    bar.style.height = `${height}%`;
    const label = `${labelFormatter.format(bucket.date)}: ${formatBytes(bucket.bytes)} moved, ${bucket.items.toLocaleString()} items`;
    column.title = label;
    column.setAttribute('aria-label', label);
    plot.append(bar);
    const caption = document.createElement('span');
    caption.className = 'chart-label';
    caption.textContent = labelFormatter.format(bucket.date);
    column.append(plot, caption);
    container.append(column);
  }
}

function renderHistory() {
  const events = [...state.history].sort((left, right) => right.timestampMs - left.timestampMs);
  const totalBytes = events.reduce((total, event) => total + event.bytesMoved, 0);
  const totalItems = events.reduce((total, event) => total + event.itemsMoved, 0);
  $('#history-total-size').textContent = formatBytes(totalBytes);
  $('#history-total-items').textContent = totalItems.toLocaleString();
  $('#history-latest').textContent = events.length
    ? new Intl.DateTimeFormat(undefined, { dateStyle: 'medium' }).format(new Date(events[0].timestampMs))
    : 'No activity yet';
  $('#history-empty').hidden = events.length > 0;
  $('#history-chart').hidden = events.length === 0;

  const rows = $('#history-rows');
  rows.replaceChildren();
  for (const event of events) {
    const row = document.createElement('tr');
    const date = document.createElement('td');
    date.textContent = new Intl.DateTimeFormat(undefined, {
      dateStyle: 'medium',
      timeStyle: 'short',
    }).format(new Date(event.timestampMs));
    const operation = document.createElement('td');
    operation.textContent = event.operation;
    const items = document.createElement('td');
    items.textContent = event.itemsMoved.toLocaleString();
    const size = document.createElement('td');
    size.textContent = formatBytes(event.bytesMoved);
    row.append(date, operation, items, size);
    rows.append(row);
  }
  renderHistoryChart();
}

async function refreshScanProgress() {
  if (!invoke || scanProgressPolling) return;
  scanProgressPolling = true;
  try {
    const progress = await invoke('scan_progress');
    state.scanPaused = progress.status === 'paused';
    state.scanCancelling = progress.status === 'cancelling';
    const count = progress.processedFiles.toLocaleString();
    const total = progress.totalFiles === null
      ? `${count} files processed`
      : `${count} of ${progress.totalFiles.toLocaleString()} files`;
    $('#scan-progress-label').textContent = progress.status === 'cancelling'
      ? 'Cancelling after the current batch…'
      : progress.status === 'paused'
        ? `Paused · ${progress.phase} · ${total}`
        : `${progress.phase} · ${total}`;
    $('#pause-scan').textContent = state.scanPaused ? 'Resume scan' : 'Pause scan';
    $('#pause-scan').disabled = state.scanCancelling;
    $('#cancel-scan').disabled = state.scanCancelling;
    if (state.scanCancelling) $('#cancel-scan').textContent = 'Cancelling…';
  } catch (error) {
    $('#scan-progress-label').textContent = `Progress unavailable: ${error}`;
  } finally {
    scanProgressPolling = false;
  }
}

async function loadHistory() {
  const error = $('#history-load-error');
  error.hidden = true;
  if (!invoke) {
    error.textContent = 'Open this interface in the Declutter desktop app to load local activity.';
    error.hidden = false;
    return;
  }
  try {
    state.history = await invoke('load_activity_history');
    renderHistory();
  } catch (reason) {
    error.textContent = `Could not load activity history: ${reason}`;
    error.hidden = false;
  }
}

function showPage(page) {
  const showHistory = page === 'history';
  $('#finder-page').hidden = showHistory;
  $('#history-page').hidden = !showHistory;
  document.querySelectorAll('.page-tab').forEach((tab) => {
    if (tab.dataset.page === page) tab.setAttribute('aria-current', 'page');
    else tab.removeAttribute('aria-current');
  });
  if (showHistory) loadHistory();
}

function selectedFiles() {
  const files = new Map(state.groups.flatMap((group) => group.files.map((file) => [file.path, file])));
  return [...document.querySelectorAll('.file-checkbox:checked')]
    .map((checkbox) => files.get(checkbox.value))
    .filter(Boolean);
}

function updateCleanupCount() {
  const count = selectedFiles().length;
  $('#cleanup-count').textContent = `${count} ${count === 1 ? 'copy' : 'copies'} selected`;
  $('#trash-button').disabled = count === 0 || state.busy;
  document.querySelectorAll('.file-checkbox, .keep-folder').forEach((control) => {
    control.disabled = state.busy;
  });
}

function configureGroupSelection(card, group) {
  const selector = card.querySelector('.keep-folder');
  const checkboxes = [...card.querySelectorAll('.file-checkbox')];
  const keepPathForFolder = new Map();
  for (const file of group.files) {
    if (!keepPathForFolder.has(file.parent)) keepPathForFolder.set(file.parent, file.path);
  }

  function chooseFolder(folder) {
    const keepPath = keepPathForFolder.get(folder);
    for (const checkbox of checkboxes) checkbox.checked = checkbox.value !== keepPath;
    card.querySelectorAll('.keep-pill').forEach((pill) => pill.remove());
    const kept = [...card.querySelectorAll('.file-info')].find((item) => item.dataset.path === keepPath);
    if (kept) {
      const pill = document.createElement('span');
      pill.className = 'keep-pill';
      pill.textContent = 'KEEP';
      kept.after(pill);
    }
    updateCleanupCount();
  }

  selector.addEventListener('change', () => chooseFolder(selector.value));
  checkboxes.forEach((checkbox) => checkbox.addEventListener('change', () => {
    card.querySelectorAll('.keep-pill').forEach((pill) => pill.remove());
    updateCleanupCount();
  }));
  chooseFolder(selector.value);
}

function addSystemWarning(container) {
  const warning = document.createElement('span');
  warning.className = 'system-warning-badge';
  warning.textContent = 'SYSTEM LOCATION';
  warning.title = 'Changing files here may affect the operating system or installed applications.';
  container.append(warning);
}

function revealPath(path, statusElement) {
  invoke('reveal_path', { path }).catch((error) => {
    statusElement.textContent = `Could not open this location: ${error}`;
  });
}

function confirmAction(title, message, confirmLabel = 'Move to Trash') {
  const dialog = $('#confirmation-dialog');
  if (dialog.open) return Promise.resolve(false);
  $('#confirmation-title').textContent = title;
  $('#confirmation-message').textContent = message;
  $('#confirmation-confirm').textContent = confirmLabel;
  return new Promise((resolve) => {
    dialog.addEventListener(
      'close',
      () => resolve(dialog.returnValue === 'confirm'),
      { once: true },
    );
    dialog.showModal();
  });
}

function confirmSystemPathAction(items) {
  const count = items.filter((item) => item.isSystemPath).length;
  return count === 0 || confirmAction(
    'System location warning',
    `System-file warning: ${count} selected ${count === 1 ? 'item is' : 'items are'} in a protected system or application location. Moving ${count === 1 ? 'it' : 'them'} may damage the OS or installed apps. Continue only if you understand the risk.`,
    'Move anyway',
  );
}

function renderGroups() {
  groupsElement.replaceChildren();
  $('#result-count').textContent = `${state.scannedFiles.toLocaleString()} files scanned · ${state.groups.length} duplicate groups`;
  $('#scanned-count').textContent = state.scannedFiles.toLocaleString();
  $('#no-duplicates').hidden = state.groups.length > 0;
  cleanupBar.hidden = state.groups.length === 0;

  for (const group of state.groups) {
    const card = document.createElement('article');
    card.className = 'duplicate-card';
    const head = document.createElement('div');
    head.className = 'duplicate-card-head';
    const heading = document.createElement('div');
    const title = document.createElement('div');
    title.className = 'file-title';
    title.textContent = group.files[0].name;
    title.title = `BLAKE3 ${group.id}`;
    const meta = document.createElement('div');
    meta.className = 'file-meta';
    meta.textContent = `${formatBytes(group.files[0].size)} · ${group.files.length} identical copies`;
    heading.append(title, meta);

    const keepControl = document.createElement('label');
    keepControl.className = 'keep-control';
    keepControl.append(document.createTextNode('Keep a copy in'));
    const select = document.createElement('select');
    select.className = 'keep-folder';
    const folders = [...new Set(group.files.map((file) => file.parent))];
    for (const folder of folders) {
      const option = document.createElement('option');
      option.value = folder;
      option.textContent = folder;
      option.title = folder;
      select.append(option);
    }
    keepControl.append(select);
    head.append(heading, keepControl);
    card.append(head);

    for (const file of group.files) {
      const row = document.createElement('div');
      row.className = 'file-row';
      const checkbox = document.createElement('input');
      checkbox.type = 'checkbox';
      checkbox.className = 'file-checkbox';
      checkbox.value = file.path;
      checkbox.setAttribute('aria-label', `Move ${file.path} to Trash`);
      const info = document.createElement('div');
      info.className = 'file-info';
      info.dataset.path = file.path;
      const name = document.createElement('div');
      name.className = 'file-name';
      name.textContent = file.name;
      name.title = file.name;
      if (file.isSystemPath) {
        row.classList.add('system-path-row');
        addSystemWarning(name);
      }
      const location = document.createElement('div');
      location.className = 'file-location';
      location.textContent = file.parent;
      location.title = file.path;
      info.append(name, location);
      if (file.isSystemPath) {
        const reveal = document.createElement('button');
        reveal.className = 'path-action';
        reveal.type = 'button';
        reveal.textContent = 'Show path';
        reveal.addEventListener('click', () => revealPath(file.path, scanStatus));
        row.append(checkbox, info);
        const size = document.createElement('div');
        size.className = 'file-size';
        size.textContent = formatBytes(file.size);
        const date = document.createElement('div');
        date.className = 'file-date';
        date.textContent = formatDate(file.modified);
        date.title = `Created: ${formatDate(file.created)}`;
        row.append(size, date, reveal);
        card.append(row);
        continue;
      }
      const size = document.createElement('div');
      size.className = 'file-size';
      size.textContent = formatBytes(file.size);
      const date = document.createElement('div');
      date.className = 'file-date';
      date.textContent = formatDate(file.modified);
      date.title = `Created: ${formatDate(file.created)}`;
      row.append(checkbox, info, size, date);
      card.append(row);
    }
    groupsElement.append(card);
    configureGroupSelection(card, group);
  }
  updateCleanupCount();
}

function renderIssues(issues) {
  const issueContainer = $('#issues');
  issueContainer.replaceChildren();
  issueContainer.hidden = issues.length === 0;
  if (!issues.length) return;
  const details = document.createElement('details');
  const summary = document.createElement('summary');
  summary.textContent = `${issues.length} items could not be scanned`;
  details.append(summary);
  for (const issue of issues) {
    const item = document.createElement('div');
    item.className = 'issue-item';
    const message = document.createElement('span');
    message.textContent = `${issue.path}: ${issue.message}`;
    item.append(message);
    if (issue.isSystemPath) {
      const warning = document.createElement('span');
      warning.className = 'issue-system-warning';
      warning.textContent = 'System location: changing this path may affect the OS or installed apps.';
      item.append(warning);
    }
    if (issue.requiresAccess || issue.path) {
      const actions = document.createElement('div');
      actions.className = 'issue-actions';
      if (issue.requiresAccess) {
        const requestAccess = document.createElement('button');
        requestAccess.className = 'path-action';
        requestAccess.type = 'button';
        requestAccess.textContent = 'Review access settings';
        requestAccess.addEventListener('click', async () => {
          try {
            await invoke('open_access_settings');
            scanStatus.textContent = 'Review the operating system access settings, grant access if appropriate, then retry.';
          } catch (error) {
            scanStatus.textContent = `${error}`;
          }
        });
        actions.append(requestAccess);
      }
      if (issue.path) {
        const showPath = document.createElement('button');
        showPath.className = 'path-action';
        showPath.type = 'button';
        showPath.textContent = 'Show path';
        showPath.addEventListener('click', () => revealPath(issue.path, scanStatus));
        actions.append(showPath);
      }
      item.append(actions);
    }
    details.append(item);
  }
  if (issues.some((issue) => issue.requiresAccess)) {
    const help = document.createElement('p');
    help.className = 'access-help';
    help.textContent = 'If access is denied, use the operating system settings or file permissions, then retry. Declutter does not elevate itself or bypass system protections.';
    details.append(help);
  }
  issueContainer.append(details);
}

function selectedHousekeepingCandidates() {
  const candidates = new Map(state.housekeepingCandidates.map((candidate) => [candidate.path, candidate]));
  return [...document.querySelectorAll('.housekeeping-checkbox:checked')]
    .map((checkbox) => candidates.get(checkbox.value))
    .filter(Boolean);
}

function updateHousekeepingSelection() {
  const selected = selectedHousekeepingCandidates();
  const itemCount = selected.reduce((total, item) => total + item.itemCount, 0);
  const size = selected.reduce((total, item) => total + item.size, 0);
  $('#housekeeping-selection-count').textContent =
    `${selected.length} candidates · ${itemCount.toLocaleString()} files · ${formatBytes(size)}`;
  $('#housekeeping-trash-button').disabled = selected.length === 0 || state.busy;
  document.querySelectorAll('.housekeeping-checkbox').forEach((checkbox) => {
    checkbox.disabled = state.busy;
  });
}

function setHousekeepingActionStatus(message) {
  const status = $('#housekeeping-action-status');
  status.textContent = message;
  status.hidden = !message;
}

function renderHousekeepingIssues(issues, expandDetails = false) {
  const issueContainer = $('#housekeeping-issues');
  issueContainer.replaceChildren();
  issueContainer.hidden = issues.length === 0;
  if (!issues.length) return;
  const details = document.createElement('details');
  details.open = expandDetails;
  const summary = document.createElement('summary');
  summary.textContent = `${issues.length} locations or items need attention`;
  details.append(summary);
  for (const issue of issues) {
    const item = document.createElement('div');
    item.className = 'issue-item';
    const message = document.createElement('span');
    message.textContent = `${issue.path || 'Cleanup scan'}: ${issue.message}`;
    item.append(message);
    if (issue.isSystemPath) {
      const warning = document.createElement('span');
      warning.className = 'issue-system-warning';
      warning.textContent = 'System location: changing this path may affect the OS or installed apps.';
      item.append(warning);
    }
    if (issue.requiresAccess || issue.path) {
      const actions = document.createElement('div');
      actions.className = 'issue-actions';
      if (issue.requiresAccess) {
        const requestAccess = document.createElement('button');
        requestAccess.className = 'path-action';
        requestAccess.type = 'button';
        requestAccess.textContent = 'Review access settings';
        requestAccess.addEventListener('click', async () => {
          try {
            await invoke('open_access_settings');
            $('#housekeeping-status').textContent = 'Review access options, grant access if appropriate, then retry.';
          } catch (error) {
            $('#housekeeping-status').textContent = `${error}`;
          }
        });
        actions.append(requestAccess);
      }
      if (issue.path) {
        const showPath = document.createElement('button');
        showPath.className = 'path-action';
        showPath.type = 'button';
        showPath.textContent = 'Show path';
        showPath.addEventListener('click', () => revealPath(issue.path, $('#housekeeping-status')));
        actions.append(showPath);
      }
      item.append(actions);
    }
    details.append(item);
  }
  if (issues.some((issue) => issue.requiresAccess)) {
    const help = document.createElement('p');
    help.className = 'access-help';
    help.textContent = 'If access is denied, use the operating system settings or file permissions, then retry. Declutter does not elevate itself or bypass system protections.';
    details.append(help);
  }
  issueContainer.append(details);
}

function renderHousekeepingCandidates() {
  const container = $('#housekeeping-candidates');
  container.replaceChildren();
  const totalSize = state.housekeepingCandidates.reduce((total, item) => total + item.size, 0);
  $('#housekeeping-summary').textContent =
    `${state.housekeepingCandidates.length} candidates · ${formatBytes(totalSize)} potential space`;
  $('#no-housekeeping-candidates').hidden = state.housekeepingCandidates.length > 0;
  $('#housekeeping-cleanup-bar').hidden =
    state.housekeepingCandidates.length === 0 && !$('#housekeeping-action-status').textContent;

  for (const candidate of state.housekeepingCandidates) {
    const row = document.createElement('article');
    row.className = 'housekeeping-candidate';
    const checkbox = document.createElement('input');
    checkbox.type = 'checkbox';
    checkbox.className = 'housekeeping-checkbox';
    checkbox.value = candidate.path;
    checkbox.setAttribute('aria-label', `Select ${candidate.name} for Trash`);
    checkbox.addEventListener('change', updateHousekeepingSelection);
    const content = document.createElement('div');
    content.className = 'housekeeping-candidate-content';
    const header = document.createElement('div');
    header.className = 'housekeeping-candidate-header';
    const title = document.createElement('span');
    title.className = 'housekeeping-candidate-title';
    title.textContent = candidate.name;
    title.title = candidate.path;
    const category = document.createElement('span');
    category.className = 'housekeeping-category';
    category.textContent = candidate.category;
    header.append(title, category);
    if (candidate.isSystemPath) {
      addSystemWarning(header);
      row.classList.add('system-path-row');
    }
    const path = document.createElement('div');
    path.className = 'file-location';
    path.textContent = candidate.path;
    path.title = candidate.path;
    const reason = document.createElement('div');
    reason.className = 'housekeeping-reason';
    reason.textContent = candidate.reason;
    if (candidate.isSystemPath) {
      reason.textContent += ' System location: changing this path may affect the OS or installed applications.';
    }
    const meta = document.createElement('div');
    meta.className = 'housekeeping-meta';
    const unit = candidate.isDirectory ? 'files' : 'file';
    meta.textContent = `${formatBytes(candidate.size)} · ${candidate.itemCount.toLocaleString()} ${unit}${candidate.itemCount === 1 ? '' : 's'} · modified ${formatDate(candidate.modified)}`;
    content.append(header, path, reason, meta);
    if (candidate.isSystemPath) {
      const reveal = document.createElement('button');
      reveal.className = 'path-action';
      reveal.type = 'button';
      reveal.textContent = 'Show path';
      reveal.addEventListener('click', () => revealPath(candidate.path, $('#housekeeping-status')));
      content.append(reveal);
    }
    row.append(checkbox, content);
    container.append(row);
  }
  updateHousekeepingSelection();
}

document.querySelectorAll('.page-tab').forEach((tab) => {
  tab.addEventListener('click', () => showPage(tab.dataset.page));
});

document.querySelectorAll('.chart-controls button').forEach((button) => {
  button.addEventListener('click', () => {
    state.historyPeriod = button.dataset.period;
    document.querySelectorAll('.chart-controls button').forEach((control) => {
      control.setAttribute('aria-pressed', String(control === button));
    });
    renderHistoryChart();
  });
});

$('#confirmation-cancel').addEventListener('click', () => {
  $('#confirmation-dialog').close('cancel');
});

$('#confirmation-confirm').addEventListener('click', () => {
  $('#confirmation-dialog').close('confirm');
});

$('#choose-folders').addEventListener('click', async () => {
  scanStatus.textContent = '';
  try {
    const selected = await invoke('pick_folders');
    for (const path of selected) {
      if (!state.folders.includes(path)) state.folders.push(path);
    }
    renderFolders();
  } catch (error) {
    scanStatus.textContent = `Could not open the folder picker: ${error}`;
  }
});

scanButton.addEventListener('click', async () => {
  if (state.busy || state.folders.length === 0) return;
  state.busy = true;
  state.scanPaused = false;
  state.scanCancelling = false;
  renderFolders();
  scanButtonLabel.textContent = 'Scanning…';
  scanStatus.textContent = 'Scanning in batches. You can pause or cancel at any time.';
  $('#scan-control-bar').hidden = false;
  $('#scan-progress-label').textContent = 'Starting scan…';
  $('#pause-scan').textContent = 'Pause scan';
  $('#pause-scan').disabled = false;
  $('#cancel-scan').textContent = 'Cancel scan';
  $('#cancel-scan').disabled = false;
  results.hidden = true;
  const progressTimer = window.setInterval(() => {
    void refreshScanProgress();
  }, 300);
  void refreshScanProgress();
  try {
    const result = await invoke('scan_paths', { paths: state.folders });
    state.groups = result.duplicateGroups;
    state.scannedFiles = result.scannedFiles;
    renderGroups();
    renderIssues(result.issues);
    results.hidden = false;
    scanStatus.textContent = result.cancelled
      ? `Scan cancelled after ${result.scannedFiles.toLocaleString()} files. Any matches found so far are shown below.`
      : result.issues.length
      ? 'Scan complete. Review the reported items that could not be read.'
      : 'Scan complete.';
  } catch (error) {
    scanStatus.textContent = `Scan failed: ${error}`;
  } finally {
    window.clearInterval(progressTimer);
    state.busy = false;
    state.scanPaused = false;
    state.scanCancelling = false;
    $('#scan-control-bar').hidden = true;
    scanButtonLabel.textContent = 'Scan for duplicates';
    renderFolders();
    updateCleanupCount();
  }
});

$('#pause-scan').addEventListener('click', async () => {
  const button = $('#pause-scan');
  button.disabled = true;
  try {
    await invoke(state.scanPaused ? 'resume_scan' : 'pause_scan');
    await refreshScanProgress();
  } catch (error) {
    scanStatus.textContent = `Could not ${state.scanPaused ? 'resume' : 'pause'} scan: ${error}`;
  } finally {
    button.disabled = state.scanCancelling;
  }
});

$('#cancel-scan').addEventListener('click', async () => {
  const button = $('#cancel-scan');
  button.disabled = true;
  try {
    await invoke('cancel_scan');
    state.scanCancelling = true;
    button.textContent = 'Cancelling…';
    $('#pause-scan').disabled = true;
    scanStatus.textContent = 'Cancellation requested. Finishing the current file batch…';
  } catch (error) {
    button.disabled = false;
    scanStatus.textContent = `Could not cancel scan: ${error}`;
  }
});

$('#add-housekeeping-folders').addEventListener('click', async () => {
  if (state.busy) return;
  $('#housekeeping-status').textContent = '';
  try {
    const selected = await invoke('pick_folders');
    for (const path of selected) {
      if (!state.housekeepingFolders.includes(path)) state.housekeepingFolders.push(path);
    }
    renderHousekeepingFolders();
  } catch (error) {
    $('#housekeeping-status').textContent = `Could not open the folder picker: ${error}`;
  }
});

$('#scan-housekeeping').addEventListener('click', async () => {
  if (state.busy) return;
  state.busy = true;
  setHousekeepingActionStatus('');
  renderFolders();
  renderHousekeepingFolders();
  $('#scan-housekeeping').textContent = 'Scanning…';
  $('#housekeeping-status').textContent = 'Checking recognized AI and app caches, backups, npm cache, and selected folders.';
  $('#housekeeping-results').hidden = true;
  try {
    const result = await invoke('scan_housekeeping', {
      installableRoots: state.housekeepingFolders,
    });
    state.housekeepingCandidates = result.candidates;
    renderHousekeepingCandidates();
    renderHousekeepingIssues(result.issues);
    $('#housekeeping-results').hidden = false;
    $('#housekeeping-status').textContent = 'Scan complete. Candidates are unchecked until you review them.';
  } catch (error) {
    $('#housekeeping-status').textContent = `Cleanup scan failed: ${error}`;
  } finally {
    state.busy = false;
    $('#scan-housekeeping').innerHTML = 'Find candidates <span aria-hidden="true">→</span>';
    renderFolders();
    renderHousekeepingFolders();
    updateHousekeepingSelection();
  }
});

$('#scan-ollama-models').addEventListener('click', async () => {
  if (state.busy) return;
  state.busy = true;
  $('#ollama-status').textContent = 'Connecting to the local Ollama service…';
  $('#scan-ollama-models').textContent = 'Checking…';
  renderFolders();
  try {
    state.ollamaModels = await invoke('list_ollama_models');
    state.ollamaModelsLoaded = true;
    renderOllamaModels();
    $('#ollama-status').textContent = state.ollamaModels.length
      ? `Found ${state.ollamaModels.length} installed ${state.ollamaModels.length === 1 ? 'model' : 'models'}.`
      : 'No Ollama models found.';
  } catch (error) {
    $('#ollama-status').textContent = `${error}`;
  } finally {
    state.busy = false;
    $('#scan-ollama-models').textContent = 'Find installed models';
    renderFolders();
  }
});

$('#delete-ollama-models').addEventListener('click', async () => {
  const models = selectedOllamaModels();
  if (state.busy || !models.length) return;
  const listedSize = models.reduce((total, model) => total + model.size, 0);
  const modelNames = models.slice(0, 4).map((model) => model.name).join(', ');
  const additionalCount = models.length - Math.min(models.length, 4);
  const additional = additionalCount ? `, and ${additionalCount} more` : '';
  const confirmed = await confirmAction(
    'Permanently delete selected Ollama models?',
    `Delete ${models.length} selected model${models.length === 1 ? '' : 's'} (${modelNames}${additional}; ${formatBytes(listedSize)} listed size) from Ollama? This cannot be undone and does not go to Trash. Models can share stored layers, so the disk space reclaimed may differ.`,
    'Delete permanently',
  );
  if (!confirmed) return;

  state.busy = true;
  $('#delete-ollama-models').textContent = 'Deleting…';
  $('#ollama-status').textContent = `Deleting ${models.length} selected ${models.length === 1 ? 'model' : 'models'} through Ollama…`;
  renderFolders();
  try {
    const result = await invoke('delete_ollama_models', {
      models: models.map(({ name, digest }) => ({ name, expectedDigest: digest })),
    });
    const removed = new Set(result.removed);
    state.ollamaModels = state.ollamaModels.filter((model) => !removed.has(model.name));
    renderOllamaModels();
    const failureText = result.failures.length
      ? ` ${result.failures.map(({ name, message }) => `${name}: ${message}`).join(' ')}`
      : '';
    $('#ollama-status').textContent =
      `Deleted ${result.removed.length} ${result.removed.length === 1 ? 'model' : 'models'} through Ollama.${failureText}`;
  } catch (error) {
    $('#ollama-status').textContent = `Could not delete the selected Ollama models: ${error}`;
  } finally {
    state.busy = false;
    $('#delete-ollama-models').textContent = 'Delete selected models';
    renderFolders();
  }
});

$('#housekeeping-trash-button').addEventListener('click', async () => {
  const candidates = selectedHousekeepingCandidates();
  if (state.busy || !candidates.length) return;
  const files = candidates.reduce((total, item) => total + item.itemCount, 0);
  const size = candidates.reduce((total, item) => total + item.size, 0);
  const confirmed = await confirmAction(
    'Move selected candidates to Trash?',
    `Move ${candidates.length} selected candidates (${files.toLocaleString()} files, about ${formatBytes(size)}) to the system Trash/Recycle Bin? Backups may contain recoverable work. Review them there before emptying Trash.`,
  );
  if (!confirmed) return;
  if (!(await confirmSystemPathAction(candidates))) return;

  state.busy = true;
  updateHousekeepingSelection();
  $('#housekeeping-trash-button').textContent = 'Moving…';
  setHousekeepingActionStatus(
    `Rechecking ${candidates.length} selected ${candidates.length === 1 ? 'candidate' : 'candidates'} before moving to Trash. Large folders may take a moment.`,
  );
  try {
    const result = await invoke('move_housekeeping_to_trash', {
      candidates: candidates.map(({ path, fingerprint, isSystemPath }) => ({
        path,
        fingerprint,
        allowSystemPath: Boolean(isSystemPath),
      })),
    });
    const moved = new Set(result.moved);
    state.housekeepingCandidates = state.housekeepingCandidates.filter((candidate) => !moved.has(candidate.path));
    const firstFailure = result.failures[0];
    const failureText = result.failures.length
      ? result.moved.length
        ? ` ${result.failures.length} could not be moved. First issue: ${firstFailure.message}`
        : ` No items were moved. ${result.failures.length} could not be moved. First issue: ${firstFailure.message}`
      : '';
    const recordWarning = result.historyError
      ? ` Activity was not recorded: ${result.historyError}`
      : '';
    const status =
      `Moved ${result.itemsMoved.toLocaleString()} items (${formatBytes(result.bytesMoved)}) to Trash. Empty Trash to reclaim disk space.${failureText}${recordWarning}`;
    setHousekeepingActionStatus(status);
    $('#housekeeping-status').textContent = status;
    renderHousekeepingCandidates();
    renderHousekeepingIssues(result.failures, true);
  } catch (error) {
    const message = `Could not move candidates to Trash: ${error}`;
    setHousekeepingActionStatus(message);
    $('#housekeeping-status').textContent = message;
  } finally {
    state.busy = false;
    $('#housekeeping-trash-button').innerHTML = 'Move selected to Trash <span aria-hidden="true">→</span>';
    renderFolders();
    renderHousekeepingFolders();
    renderHousekeepingCandidates();
  }
});

$('#trash-button').addEventListener('click', async () => {
  const files = selectedFiles();
  if (!files.length || state.busy) return;
  const confirmed = await confirmAction(
    'Move duplicate copies to Trash?',
    `Move ${files.length} selected ${files.length === 1 ? 'copy' : 'copies'} to the system Trash/Recycle Bin? You can review them there before emptying it.`,
  );
  if (!confirmed) return;
  if (!(await confirmSystemPathAction(files))) return;

  state.busy = true;
  updateCleanupCount();
  $('#trash-button').textContent = 'Moving…';
  try {
    const result = await invoke('move_to_trash', {
      files: files.map((file) => ({
        path: file.path,
        expectedHash: file.hash,
        allowSystemPath: Boolean(file.isSystemPath),
      })),
    });
    const moved = new Set(result.moved);
    state.groups = state.groups
      .map((group) => ({ ...group, files: group.files.filter((file) => !moved.has(file.path)) }))
      .filter((group) => group.files.length > 1);
    renderGroups();
    const failureText = result.failures.length
      ? ` ${result.failures.length} file${result.failures.length === 1 ? '' : 's'} could not be moved; see the details below.`
      : '';
    const recordWarning = result.historyError ? ` Activity was not recorded: ${result.historyError}` : '';
    scanStatus.textContent = `Moved ${result.itemsMoved.toLocaleString()} ${result.itemsMoved === 1 ? 'file' : 'files'} (${formatBytes(result.bytesMoved)}) to Trash. Empty Trash to reclaim disk space.${failureText}${recordWarning}`;
    if (result.failures.length) {
      renderIssues(result.failures.map((failure) => ({ path: failure.path, message: failure.message })));
    }
  } catch (error) {
    scanStatus.textContent = `Could not move files to Trash: ${error}`;
  } finally {
    state.busy = false;
    $('#trash-button').innerHTML = 'Move selected to Trash <span aria-hidden="true">→</span>';
    renderGroups();
  }
});

if (!invoke) {
  scanStatus.textContent = 'Open this interface in the Declutter desktop app to scan folders.';
  $('#choose-folders').disabled = true;
}
renderFolders();
renderHousekeepingFolders();
