const byId = (id) => document.getElementById(id);
const form = byId("transfer-form");
const amount = byId("amount");
const feedback = byId("feedback");
const names = ["Meera", "Arjun"];
const startingBalances = [85_000, 15_000];
const maxPaise = 10_000_000;
const number = new Intl.NumberFormat("en-IN");
const storageKey = "khata-demo-wallets";
const historyKey = "khata-demo-api-history";
const savedHistory = readSession(historyKey);
const calls = Array.isArray(savedHistory) ? savedHistory : [];

let walletIds = [];
let balances = null;
let sender = 0;
let pending = null;
let last = null;

function formatPaise(paise) {
  const rupees = number.format(Math.floor(paise / 100));
  return `₹${rupees}.${String(paise % 100).padStart(2, "0")}`;
}

function parseAmount(value) {
  const parts = /^(\d{1,6})(?:\.(\d{1,2}))?$/.exec(value.trim());
  if (!parts) return null;
  const paise = Number(parts[1]) * 100 + Number((parts[2] ?? "").padEnd(2, "0"));
  return paise > 0 && paise <= maxPaise ? paise : null;
}

async function request(path, { payload, key, method = "POST" } = {}) {
  const call = { method, path, payload, key, response: null, sentAt: new Date().toISOString() };
  calls.push(call);
  const updateCall = addCall(call, true);
  writeSession(historyKey, calls);

  const headers = {};
  if (payload) headers["Content-Type"] = "application/json";
  if (key) headers["Idempotency-Key"] = key;
  let response;
  try {
    response = await fetch(path, {
      method,
      headers,
      body: payload ? JSON.stringify(payload) : undefined,
      cache: "no-store",
      signal: AbortSignal.timeout(8_000),
    });
    const timestamp = response.headers.get("X-Request-Timestamp-Ms");
    const receivedAt = new Date(Number(timestamp));
    if (timestamp && Number.isFinite(receivedAt.getTime())) {
      call.receivedAt = receivedAt.toISOString();
    }
    call.response = { status: response.status, body: await response.json() };
    return call.response;
  } catch (error) {
    call.response = {
      status: response?.status,
      message: response ? "Response was not JSON." : "No response received.",
    };
    throw error;
  } finally {
    updateCall();
    writeSession(historyKey, calls);
  }
}

function addCall(call, pending = false) {
  const row = document.createElement("details");
  row.className = "api-call";
  const summary = document.createElement("summary");
  const requestLine = document.createElement("span");
  requestLine.className = "call-request";
  const route = document.createElement("span");
  route.className = "call-route";
  route.textContent = `${call.method} ${call.path}`;
  const time = document.createElement("time");
  time.className = "call-time";
  requestLine.append(route, time);
  const status = document.createElement("span");
  status.className = "call-status";
  summary.append(requestLine, status);

  const payloads = document.createElement("div");
  payloads.className = "payloads";
  const requestBody = document.createElement("pre");
  requestBody.setAttribute("aria-label", "Request");
  requestBody.textContent = [
    route.textContent,
    call.key && `Idempotency-Key: ${call.key}`,
    call.payload ? JSON.stringify(call.payload, null, 2) : "No request body",
  ].filter(Boolean).join("\n\n");
  const responseBody = document.createElement("pre");
  responseBody.setAttribute("aria-label", "Response");
  payloads.append(requestBody, responseBody);
  row.append(summary, payloads);
  byId("api-calls").prepend(row);
  byId("api-history").hidden = false;
  byId("call-count").textContent = `(${calls.length})`;

  const updateCall = () => {
    const timestamp = call.receivedAt ?? call.sentAt;
    time.hidden = !timestamp;
    if (timestamp) {
      time.dateTime = timestamp;
      const utc = timestamp.replace("T", " ").replace("Z", " UTC");
      time.textContent = call.receivedAt ? utc : `${utc} (browser)`;
    }
    const response = call.response;
    status.textContent = response?.status ? `HTTP ${response.status}` : pending && !response ? "Pending" : "No response";
    status.dataset.error = String(Boolean(response?.message || response?.status >= 400));
    responseBody.textContent = response?.message ?? (response ? JSON.stringify(response.body, null, 2) : status.textContent);
  };
  updateCall();
  return updateCall;
}

function report(message, error = false) {
  feedback.textContent = message;
  feedback.dataset.error = String(error);
}

async function run(label, operation, failure = "Couldn’t reach the wallet. Try again.") {
  const controls = document.querySelectorAll("button, input");
  controls.forEach((control) => { control.disabled = true; });
  form.setAttribute("aria-busy", "true");
  report(label);
  try {
    await operation();
    return true;
  } catch {
    report(failure, true);
    return false;
  } finally {
    controls.forEach((control) => { control.disabled = false; });
    form.removeAttribute("aria-busy");
  }
}

function writeSession(key, value) {
  try {
    sessionStorage.setItem(key, JSON.stringify(value));
  } catch {
    // This tab can still use the demo with browser storage disabled.
  }
}

function readSession(key) {
  try {
    return JSON.parse(sessionStorage.getItem(key));
  } catch {
    return null;
  }
}

function renderRoute() {
  byId("sender").textContent = names[sender];
  byId("recipient").textContent = names[1 - sender];
}

async function readBalances(ids, animate = false) {
  const results = await Promise.all(ids.map((id) => request(`/accounts/${id}/balance`, { method: "GET" })));
  if (results.some(({ status, body }) => status !== 200 || !Number.isSafeInteger(body.balance))) return false;

  balances = results.map(({ body }) => body.balance);
  const total = balances[0] + balances[1];
  if (!Number.isSafeInteger(total)) return false;

  ["balance-meera", "balance-arjun", "balance-total"].forEach((id, index) => {
    const element = byId(id);
    const next = formatPaise(index === 2 ? total : balances[index]);
    if (animate && next !== element.textContent) {
      element.classList.add("balance-changed");
      element.addEventListener("animationend", () => element.classList.remove("balance-changed"), { once: true });
    }
    element.textContent = next;
  });

  const share = byId("balance-share");
  share.hidden = total === 0;
  share.value = total ? balances[0] / total * 100 : 0;
  return true;
}

function showWallet(ids) {
  walletIds = ids;
  writeSession(storageKey, ids);
  byId("start-panel").hidden = true;
  form.hidden = false;
  byId("swap").hidden = false;
  byId("reset").hidden = false;
}

async function startDemo() {
  const started = await run("Creating wallets…", async () => {
    const accounts = await Promise.all([request("/accounts"), request("/accounts")]);
    if (accounts.some(({ status }) => status !== 201)) throw new Error("Account creation failed");

    const ids = accounts.map(({ body }) => body.account_id);
    const deposits = await Promise.all(ids.map((id, index) => request(`/accounts/${id}/deposit`, {
      payload: { amount: startingBalances[index] },
      key: `demo-seed-${id}`,
    })));
    if (deposits.some(({ status }) => status !== 201) || !await readBalances(ids)) {
      throw new Error("Demo funding failed");
    }

    sender = 0;
    pending = null;
    last = null;
    amount.value = "125";
    amount.removeAttribute("aria-invalid");
    byId("receipt").hidden = true;
    renderRoute();
    showWallet(ids);
    report("");
  });
  if (started) amount.focus();
}

function showReceipt(response, message) {
  byId("receipt-summary").textContent = message;
  byId("receipt").hidden = false;
  byId("replay").hidden = response.status !== 201;
}

async function sendTransfer(transfer, replay = false) {
  await run(replay ? "Replaying request…" : "Sending…", async () => {
    const response = await request("/transfers", transfer);
    if (response.status >= 500) {
      report("The wallet is busy. Retry this request.", true);
      return;
    }

    if (pending === transfer) pending = null;
    if (response.status !== 201) {
      const message = response.body.error === "insufficient_funds"
        ? `${names[transfer.sender]} doesn’t have enough funds.`
        : "The wallet refused this transfer.";
      amount.setAttribute("aria-invalid", "true");
      showReceipt(response, "Transfer refused");
      report(message, true);
      return;
    }

    last = { ...transfer, id: response.body.transaction_id };
    const sent = `${formatPaise(transfer.payload.amount)} from ${names[transfer.sender]} to ${names[1 - transfer.sender]}`;
    const isReplay = replay && response.body.transaction_id === transfer.id;
    const summary = isReplay ? "Same receipt. No second transfer." : sent;
    showReceipt(response, summary);
    let refreshed = false;
    try {
      refreshed = await readBalances(walletIds, !replay);
    } catch {
      // The receipt still confirms the transfer if the balance read fails.
    }
    report(refreshed ? (isReplay ? "Request replayed." : "Transfer sent.") : "Receipt saved. Reload to refresh balances.", !refreshed);
  }, "Couldn’t confirm the transfer. Retry the same request.");
}

byId("start").addEventListener("click", startDemo);
byId("reset").addEventListener("click", startDemo);
byId("swap").addEventListener("click", () => {
  sender = 1 - sender;
  amount.removeAttribute("aria-invalid");
  report("");
  renderRoute();
});
byId("overdraft").addEventListener("click", () => {
  const paise = balances[sender] + 100;
  if (paise > maxPaise) {
    report("The demo amount limit is ₹1,00,000.", true);
    return;
  }
  amount.value = `${Math.floor(paise / 100)}.${String(paise % 100).padStart(2, "0")}`;
  amount.removeAttribute("aria-invalid");
  amount.focus();
  report("");
});
amount.addEventListener("input", () => {
  amount.removeAttribute("aria-invalid");
  report("");
});
form.addEventListener("submit", (event) => {
  event.preventDefault();
  const paise = parseAmount(amount.value);
  if (paise === null) {
    amount.setAttribute("aria-invalid", "true");
    report("Enter ₹0.01 to ₹1,00,000, with up to two decimal places.", true);
    amount.focus();
    return;
  }

  if (pending?.sender !== sender || pending.payload.amount !== paise) {
    pending = {
      sender,
      key: crypto.randomUUID(),
      payload: { from_account_id: walletIds[sender], to_account_id: walletIds[1 - sender], amount: paise },
    };
  }
  sendTransfer(pending);
});
byId("replay").addEventListener("click", () => sendTransfer(last, true));

calls.forEach((call) => addCall(call));
const savedIds = readSession(storageKey);
if (Array.isArray(savedIds) && savedIds.length === 2 && savedIds.every((id) => typeof id === "string" && /^[a-f0-9-]{36}$/.test(id))) {
  run("Checking balances…", async () => {
    if (await readBalances(savedIds)) {
      showWallet(savedIds);
    } else {
      writeSession(storageKey, []);
    }
    report("");
  });
}
