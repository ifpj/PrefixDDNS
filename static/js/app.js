const templates = {
  webhook: {
    name: "Generic Webhook",
    webhook_method: "POST",
    webhook_url: "https://example.com/webhook",
    webhook_headers: { "Content-Type": "application/json" },
    webhook_body: JSON.stringify({ ip: "{{combined_ip}}" }, null, 2),
    suffix: "::1",
  },
  cloudflare: {
    name: "Cloudflare DNS",
    webhook_method: "PUT",
    webhook_url:
      "https://api.cloudflare.com/client/v4/zones/YOUR_ZONE_ID/dns_records/YOUR_RECORD_ID",
    webhook_headers: {
      Authorization: "Bearer YOUR_TOKEN",
      "Content-Type": "application/json",
    },
    webhook_body: JSON.stringify(
      {
        type: "AAAA",
        name: "example.com",
        content: "{{combined_ip}}",
        ttl: 120,
        proxied: false,
      },
      null,
      2,
    ),
    suffix: "::1",
  },
  dynv6: {
    name: "Dynv6 (Zone)",
    webhook_method: "GET",
    webhook_url:
      "https://dynv6.com/api/update?hostname=YOUR_HOSTNAME&token=YOUR_TOKEN&ipv6={{combined_ip}}",
    webhook_headers: {},
    webhook_body: null,
    suffix: "::1",
  },
  dynv6_subdomain: {
    name: "Dynv6 (Subdomain)",
    webhook_method: "PATCH",
    retry_on_failure: true,
    webhook_url:
      "https://dynv6.com/api/v2/zones/YOUR_ZONE_ID/records/YOUR_RECORD_ID",
    webhook_headers: {
      Authorization: "Bearer YOUR_TOKEN",
      "Content-Type": "application/json",
    },
    webhook_body: JSON.stringify({ data: "{{combined_ip}}" }, null, 2),
    suffix: "::1",
  },
  dynu: {
    name: "Dynu (Zone)",
    webhook_method: "GET",
    webhook_url:
      "https://api.dynu.com/nic/update?hostname=YOUR_HOSTNAME&myipv6={{combined_ip}}&username=YOUR_USERNAME&password=YOUR_PASSWORD",
    webhook_headers: {},
    webhook_body: null,
    suffix: "::1",
  },
  dynu_subdomain: {
    name: "Dynu (Subdomain/Alias)",
    webhook_method: "GET",
    webhook_url:
      "https://api.dynu.com/nic/update?hostname=YOUR_ROOT_DOMAIN&alias=YOUR_SUBDOMAIN&myipv6={{combined_ip}}&username=YOUR_USERNAME&password=YOUR_PASSWORD",
    webhook_headers: {},
    webhook_body: null,
    suffix: "::1",
  },
  afraid: {
    name: "Afraid.org (FreeDNS)",
    webhook_method: "GET",
    webhook_url:
      "https://freedns.afraid.org/dynamic/update.php?YOUR_TOKEN&address={{combined_ip}}",
    webhook_headers: {},
    webhook_body: null,
    suffix: "::1",
  },
  duckdns: {
    name: "DuckDNS",
    webhook_method: "GET",
    webhook_url:
      "https://www.duckdns.org/update?domains=YOUR_DOMAIN&token=YOUR_TOKEN&ipv6={{combined_ip}}",
    webhook_headers: {},
    webhook_body: null,
    suffix: "::1",
  },
  desec: {
    name: "deSEC.io",
    webhook_method: "GET",
    webhook_url:
      "https://update.dedyn.io/?hostname=YOUR_FULL_DOMAIN&myipv6={{combined_ip}}",
    webhook_headers: { Authorization: "Token YOUR_TOKEN" },
    webhook_body: null,
    suffix: "::1",
  },
  ydns: {
    name: "YDNS",
    webhook_method: "GET",
    webhook_url:
      "https://ydns.io/api/v1/update/?host=YOUR_HOST&ip={{combined_ip}}",
    webhook_headers: { Authorization: "Basic YOUR_BASE64_AUTH" },
    webhook_body: null,
    suffix: "::1",
  },
};

const byId = (id) => document.getElementById(id);
const saveButton = byId("global-save-btn");
const notice = byId("config-notice");
let config;
let version;
let saved;
let toastTimeout;

function toast(text) {
  const container = byId("toast-container");
  container.textContent = text;
  clearTimeout(toastTimeout);
  toastTimeout = setTimeout(() => (container.textContent = ""), 3600);
}

function showNotice(message) {
  notice.querySelector("span").textContent = message;
  notice.hidden = false;
  notice.scrollIntoView({ block: "nearest" });
}

// Header order is immaterial. Keep task order significant.
function snapshot(data) {
  return JSON.stringify(data, (_, value) =>
    value && typeof value === "object" && !Array.isArray(value)
      ? Object.fromEntries(
          Object.keys(value)
            .sort()
            .map((key) => [key, value[key]]),
        )
      : value,
  );
}

function warnBeforeLeaving(event) {
  event.preventDefault();
  event.returnValue = true;
}

function syncSaveState() {
  const dirty = snapshot(config) !== saved;
  saveButton.classList.toggle("unsaved-indicator", dirty);
  saveButton.title = dirty ? "有未保存的更改" : "配置未改动";
  saveButton.querySelector("span").textContent = dirty
    ? "保存更改"
    : "保存配置";
  if (dirty) window.addEventListener("beforeunload", warnBeforeLeaving);
  else window.removeEventListener("beforeunload", warnBeforeLeaving);
  return dirty;
}

async function loadConfig() {
  if (
    config &&
    syncSaveState() &&
    !confirm("重新加载会丢弃本页未保存的更改，继续吗？")
  )
    return;
  byId("reload-btn").disabled = true;
  byId("settings-btn").disabled = true;
  byId("add-task-btn").disabled = true;
  byId("tasks-list").inert = true;
  saveButton.disabled = true;
  try {
    const response = await fetch("/api/config", { cache: "no-store" });
    if (!response.ok) throw new Error("HTTP " + response.status);
    const data = await response.json();
    const tag = response.headers.get("ETag");
    if (!tag) throw new Error("未收到配置版本");
    version = tag;
    config = data;
    saved = snapshot(data);
    notice.hidden = true;
    renderTasks();
    setLogLimit(data.log_limit);
    if (!stream) connect();
  } catch (error) {
    showNotice("读取配置失败，" + error.message);
  } finally {
    byId("reload-btn").disabled = false;
    byId("settings-btn").disabled = !config;
    byId("add-task-btn").disabled = !config;
    byId("tasks-list").inert = false;
    saveButton.disabled = !config || !notice.hidden;
  }
}

async function saveConfig() {
  const body = snapshot(config);
  if (body === saved) return toast("配置没有变化");
  const limit = config.log_limit;
  saveButton.disabled = true;
  try {
    const response = await fetch("/api/config", {
      method: "POST",
      headers: { "Content-Type": "application/json", "If-Match": version },
      body,
    });
    if (response.status === 412) {
      showNotice("其他页面已更新配置。本页编辑仍保留，请先核对，再重新加载。");
      return;
    }
    if (!response.ok) throw new Error(await response.text());
    version = response.headers.get("ETag");
    saved = body;
    setLogLimit(limit);
    if (!version) showNotice("配置已保存，请重新加载以获取最新版本。");
    toast(syncSaveState() ? "已保存，后续修改仍待保存" : "配置已保存");
  } catch (error) {
    toast("保存失败，" + error.message);
  } finally {
    saveButton.disabled = !notice.hidden;
  }
}

saveButton.addEventListener("click", saveConfig);
byId("reload-btn").addEventListener("click", loadConfig);
document
  .querySelectorAll("dialog .close")
  .forEach((button) =>
    button.addEventListener("click", () => button.closest("dialog").close()),
  );

const settings = byId("settings-modal");
const limitInput = byId("setting-log-limit");
const startupInput = byId("setting-run-on-startup");
byId("settings-btn").addEventListener("click", () => {
  limitInput.value = config.log_limit;
  startupInput.checked = config.run_on_startup;
  settings.showModal();
});
byId("settings-form").addEventListener("submit", (event) => {
  event.preventDefault();
  config.log_limit = limitInput.valueAsNumber;
  config.run_on_startup = startupInput.checked;
  syncSaveState();
  settings.close();
});

// Task list and editor
function updateCount() {
  const count = config.tasks.filter((task) => task.enabled).length;
  byId("task-count").textContent =
    "已启用 " + count + " / " + config.tasks.length;
}

function endpoint(url) {
  try {
    return new URL(url).host || "自定义地址";
  } catch {
    return "自定义地址";
  }
}

function renderTasks() {
  const list = byId("tasks-list");
  list.replaceChildren();
  byId("no-tasks-msg").hidden = config.tasks.length > 0;
  config.tasks.forEach((task, index) => {
    const row =
      byId("task-item-template").content.firstElementChild.cloneNode(true);
    const write = (selector, text) => {
      const cell = row.querySelector(selector);
      cell.textContent = text;
      cell.title = text;
    };
    write(".task-name", task.name);
    write(".suffix", task.suffix);
    write(".host", endpoint(task.webhook_url));
    write(".method", task.webhook_method.toUpperCase());
    row
      .querySelector(".edit-btn")
      .setAttribute("aria-label", "编辑 " + task.name);
    row.classList.toggle("disabled", !task.enabled);
    const bind = (selector, field, label) => {
      const input = row.querySelector(selector);
      input.setAttribute("aria-label", task.name + " " + label);
      input.checked = task[field];
      input.addEventListener("change", () => {
        task[field] = input.checked;
        row.classList.toggle("disabled", !task.enabled);
        updateCount();
        syncSaveState();
      });
    };
    bind(".task-api-toggle", "allow_api_trigger", "API 触发");
    bind(".task-enable-toggle", "enabled", "自动更新");
    row.addEventListener("click", (event) => {
      if (!event.target.closest("label")) openEditor(index);
    });
    list.append(row);
  });
  updateCount();
  syncSaveState();
}

const editor = byId("task-modal");
const taskForm = byId("task-form");
const fields = Object.fromEntries(
  ["name", "suffix", "method", "url", "headers", "body", "retry"].map((key) => [
    key,
    byId("modal-task-" + key),
  ]),
);
const template = byId("template-selector");
const feedback = byId("task-error");
const testButton = byId("modal-test-btn");
let taskIndex;
let initialFields;
let testController;

template.add(new Option("空白任务", ""));
for (const [key, value] of Object.entries(templates))
  template.add(new Option(value.name, key));
template.addEventListener("change", () =>
  fillEditor(templates[template.value]),
);
byId("add-task-btn").addEventListener("click", () => openEditor(-1));

function fillEditor(task = {}) {
  fields.name.value = task.name ?? "";
  fields.suffix.value = task.suffix ?? "::1";
  fields.method.value = (task.webhook_method ?? "GET").toUpperCase();
  fields.url.value = task.webhook_url ?? "";
  fields.headers.value = Object.entries(task.webhook_headers ?? {})
    .map(([k, v]) => k + ": " + v)
    .join("\n");
  fields.body.value = task.webhook_body ?? "";
  fields.retry.value = String(task.retry_on_failure ?? "default");
  feedback.hidden = true;
}

function openEditor(index) {
  taskIndex = index;
  const isNew = index === -1;
  byId("task-modal-title").textContent = isNew ? "新增任务" : "编辑任务";
  byId("modal-delete-btn").hidden = isNew;
  byId("modal-copy-btn").hidden = isNew;
  byId("template-label").hidden = !isNew;
  byId("modal-save-btn").textContent = isNew ? "添加" : "完成";
  template.value = "";
  fillEditor(config.tasks[index]);
  initialFields = Object.fromEntries(
    Object.entries(fields).map(([key, field]) => [key, field.value]),
  );
  editor.showModal();
  editor.querySelector(".dialog-content").scrollTop = 0;
  (isNew ? template : fields.name).focus();
}

function taskMessage(text, success = false) {
  feedback.textContent = text;
  feedback.classList.toggle("success", success);
  feedback.hidden = false;
  feedback.scrollIntoView({ block: "nearest" });
}

function readHeaders(text) {
  const headers = Object.create(null);
  for (const line of text.split("\n")) {
    if (!line.trim()) continue;
    const split = line.indexOf(":");
    const name = line.slice(0, split).trim();
    if (split < 1 || !name)
      throw new Error("每行请填写一个请求头，格式为 Header: value");
    headers[name] = line.slice(split + 1).trim();
  }
  return headers;
}

function newId() {
  return (
    crypto.randomUUID?.() ??
    Array.from(crypto.getRandomValues(new Uint32Array(4))).join("-")
  );
}

function readTask() {
  const task = config.tasks[taskIndex];
  // Preserve unchanged fields exactly, including CRLF bodies and empty strings.
  const changed = (key) => !task || fields[key].value !== initialFields[key];
  const name = changed("name") ? fields.name.value.trim() : task.name;
  if (!name || !fields.suffix.value.trim() || !fields.url.value.trim())
    throw new Error("请填写任务名称、IPv6 后缀和 Webhook URL");
  if (
    config.tasks.some(
      (item, i) => i !== taskIndex && item.name.trim() === name.trim(),
    )
  )
    throw new Error("任务名称已存在");
  return {
    id: task?.id ?? newId(),
    name,
    suffix: changed("suffix") ? fields.suffix.value.trim() : task.suffix,
    webhook_method: changed("method")
      ? fields.method.value
      : task.webhook_method,
    webhook_url: changed("url") ? fields.url.value.trim() : task.webhook_url,
    webhook_headers: changed("headers")
      ? readHeaders(fields.headers.value)
      : task.webhook_headers,
    webhook_body: changed("body")
      ? fields.body.value || null
      : task.webhook_body,
    retry_on_failure:
      fields.retry.value === "default"
        ? undefined
        : fields.retry.value === "true",
    enabled: task?.enabled ?? true,
    allow_api_trigger: task?.allow_api_trigger ?? false,
  };
}

function finishEdit() {
  editor.close();
  renderTasks();
}

taskForm.addEventListener("submit", (event) => {
  event.preventDefault();
  try {
    const task = readTask();
    if (taskIndex === -1) config.tasks.push(task);
    else config.tasks[taskIndex] = task;
    finishEdit();
  } catch (error) {
    taskMessage(error.message);
  }
});

byId("modal-copy-btn").addEventListener("click", () => {
  const task = config.tasks[taskIndex];
  const base = task.name.trim() + " 副本";
  let name = base;
  let n = 2;
  while (config.tasks.some((item) => item.name.trim() === name))
    name = base + " " + n++;
  config.tasks.push({ ...task, id: newId(), name });
  finishEdit();
});
byId("modal-delete-btn").addEventListener("click", () => {
  if (
    !confirm(
      "删除任务「" + config.tasks[taskIndex].name + "」？保存配置后生效。",
    )
  )
    return;
  config.tasks.splice(taskIndex, 1);
  finishEdit();
});

editor.addEventListener("close", () => {
  testController?.abort();
  testButton.disabled = false;
});
taskForm.addEventListener("input", () => (feedback.hidden = true));
testButton.addEventListener("click", async () => {
  if (!taskForm.reportValidity()) return;
  testController = new AbortController();
  const { signal } = testController;
  try {
    const task = readTask();
    const send = async (preview) => {
      const response = await fetch("/api/test-webhook", {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ task, fake_ip: "2001:db8::1", preview }),
        signal,
      });
      if (!response.ok) throw new Error(await response.text());
      return response;
    };
    testButton.disabled = true;
    feedback.hidden = true;
    const preview = await (await send(true)).json();
    if (
      !confirm(
        "向 " +
          preview.target +
          " 发送真实的 " +
          preview.method +
          " 请求？\n\n测试地址 " +
          preview.combined_ip +
          "\n这可能覆盖正在使用的 DNS 记录。",
      )
    )
      return;
    await send(false);
    taskMessage("测试请求已成功发送", true);
  } catch (error) {
    if (!signal.aborted) taskMessage("测试失败，" + error.message);
  } finally {
    if (!signal.aborted) testButton.disabled = false;
  }
});

// Live address and logs
function expandAddress(address) {
  if (!address) return Array(8).fill("----");
  const [left, right] = address
    .replace(
      /(\d+)\.(\d+)\.(\d+)\.(\d+)$/,
      (_, a, b, c, d) =>
        ((a << 8) | b).toString(16) + ":" + ((c << 8) | d).toString(16),
    )
    .split("::");
  const high = left ? left.split(":") : [];
  const low = right ? right.split(":") : [];
  const zeros = Array(8 - high.length - low.length).fill("0");
  return [...high, ...zeros, ...low].map((word) => word.padStart(4, "0"));
}

function renderNetwork(status) {
  const prefix = byId("prefix");
  const available = !!status.prefix;
  prefix.classList.toggle("waiting", !available);
  prefix.textContent = status.prefix || "等待 IPv6 地址";
  if (available) {
    const mask = document.createElement("span");
    mask.textContent = "/64";
    prefix.append(mask);
  }
  byId("copy-prefix").hidden = !available;
  byId("interface").textContent = status.interface || "所有接口";
  byId("address").textContent = status.address || "暂无可用地址";
  const map = byId("bitfield");
  map.classList.toggle("idle", !available);
  map.replaceChildren();
  for (const word of expandAddress(status.address)) {
    const group = document.createElement("div");
    group.className = "word";
    group.textContent = word;
    const bits = document.createElement("div");
    bits.className = "bits";
    const value = parseInt(word, 16);
    for (let i = 15; i >= 0; i--) {
      const bar = document.createElement("i");
      if (value & (1 << i)) bar.className = "one";
      bits.append(bar);
    }
    group.title = available
      ? word + " · " + value.toString(2).padStart(16, "0")
      : "";
    group.append(bits);
    map.append(group);
  }
}

byId("copy-prefix").addEventListener("click", async () => {
  const prefix = byId("prefix");
  try {
    await navigator.clipboard.writeText(prefix.textContent);
  } catch {
    // The Clipboard API may be unavailable on a LAN over plain HTTP.
    const selection = getSelection();
    selection.selectAllChildren(prefix);
    if (!document.execCommand("copy")) return toast("已选中前缀，请手动复制");
    selection.removeAllRanges();
  }
  toast("前缀已复制");
});

const logs = [];
const output = byId("logs-output");
const filter = byId("log-filter");
const pauseButton = byId("pause-btn");
let logLimit = 100;
let pausedLogs = null;
let stream;

function setLogLimit(limit) {
  logLimit = limit;
  logs.splice(0, Math.max(0, logs.length - limit));
  if (!pausedLogs) renderLogs();
}

function makeEntry(log) {
  const row = document.createElement("div");
  row.className = "log-entry";
  const write = (name, text) => {
    const span = document.createElement("span");
    span.className = "log-" + name;
    span.textContent = text;
    row.append(span);
    return span;
  };
  write("time", log.timestamp.slice(-8)).title = log.timestamp;
  write("level", log.level).classList.add(log.level);
  write("source", log.source);
  write("msg", log.message);
  return row;
}

function updateLogCount() {
  byId("log-count").textContent = output.childElementCount;
  byId("empty-log").hidden = output.childElementCount !== 0;
  byId("empty-log").textContent = !logLimit
    ? "日志保留条数为 0"
    : filter.value === "all"
      ? "暂无日志"
      : "没有匹配的日志";
}

function renderLogs() {
  output.replaceChildren();
  for (const entry of pausedLogs ?? logs) {
    if (filter.value === "all" || entry.level === filter.value)
      output.prepend(entry.row);
  }
  updateLogCount();
}

function appendLog(log) {
  if (!logLimit) return;
  const row = makeEntry(log);
  logs.push({ level: log.level, row });
  const expired = logs.length > logLimit ? logs.shift() : null;
  if (pausedLogs) return;
  expired?.row.remove();
  if (filter.value === "all" || filter.value === log.level) output.prepend(row);
  updateLogCount();
}

function clearLogs() {
  logs.length = 0;
  if (pausedLogs) pausedLogs.length = 0;
  renderLogs();
}
byId("clear-logs-btn").addEventListener("click", clearLogs);
filter.addEventListener("change", renderLogs);
pauseButton.addEventListener("click", () => {
  const paused = pausedLogs === null;
  pausedLogs = paused ? logs.slice() : null;
  pauseButton.setAttribute("aria-pressed", String(paused));
  pauseButton.title = paused ? "继续显示新日志" : "暂停显示新日志";
  pauseButton.setAttribute("aria-label", pauseButton.title);
  pauseButton.querySelector("span").textContent = paused ? "继续" : "暂停";
  pauseButton
    .querySelector("use")
    .setAttribute("href", paused ? "#i-play" : "#i-pause");
  if (!paused) {
    renderLogs();
    output.scrollTop = 0;
  }
});

function connect() {
  stream = new EventSource("/events");
  const status = (state, text) => {
    byId("connection").dataset.state = state;
    byId("connection-text").textContent = text;
  };
  stream.onopen = () => {
    // Each connection replays the server history before sending live logs.
    logs.length = 0;
    if (!pausedLogs) renderLogs();
    status("connected", "已连接");
  };
  stream.addEventListener("network", (event) =>
    renderNetwork(JSON.parse(event.data)),
  );
  stream.onmessage = (event) => appendLog(JSON.parse(event.data));
  stream.onerror = () => {
    status("disconnected", "重连中");
    if (stream.readyState === EventSource.CLOSED) setTimeout(connect, 3000);
  };
}

loadConfig();
