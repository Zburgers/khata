const byId = (id) => document.getElementById(id);
const form = byId("transfer-form");
const amount = byId("amount");
const feedback = byId("feedback");
const names = ["Meera", "Arjun"];
const startingBalances = [85_000, 15_000];
const maxPaise = 10_000_000;
const number = new Intl.NumberFormat("en-IN");
const storageKey = "khata-demo-wallets";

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
  const headers = {};
  if (payload) headers["Content-Type"] = "application/json";
  if (key) headers["Idempotency-Key"] = key;
  const response = await fetch(path, {
    method,
    headers,
    body: payload ? JSON.stringify(payload) : undefined,
    cache: "no-store",
    signal: AbortSignal.timeout(8_000),
  });
  return { status: response.status, body: await response.json() };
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

function remember(ids) {
  try {
    sessionStorage.setItem(storageKey, JSON.stringify(ids));
  } catch {
    // This tab can still use the demo with browser storage disabled.
  }
}

function restore() {
  try {
    const ids = JSON.parse(sessionStorage.getItem(storageKey));
    if (ids?.length === 2 && ids.every((id) => typeof id === "string" && /^[a-f0-9-]{36}$/.test(id))) {
      return ids;
    }
  } catch {
    // A stale or unavailable session can be replaced by starting a demo.
  }
  return [];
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
  remember(ids);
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
    byId("api-details").open = false;
    renderRoute();
    showWallet(ids);
    report("");
  });
  if (started) amount.focus();
}

function showReceipt(transfer, response, message) {
  byId("receipt-summary").textContent = message;
  byId("request-payload").textContent = `POST /transfers\nIdempotency-Key: ${transfer.key}\n\n${JSON.stringify(transfer.payload, null, 2)}`;
  byId("response-payload").textContent = `HTTP ${response.status}\n\n${JSON.stringify(response.body, null, 2)}`;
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
      showReceipt(transfer, response, "Transfer refused");
      report(message, true);
      return;
    }

    last = { ...transfer, id: response.body.transaction_id };
    const sent = `${formatPaise(transfer.payload.amount)} from ${names[transfer.sender]} to ${names[1 - transfer.sender]}`;
    const isReplay = replay && response.body.transaction_id === transfer.id;
    const summary = isReplay ? "Same receipt. No second transfer." : sent;
    showReceipt(transfer, response, summary);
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

const savedIds = restore();
if (savedIds.length) {
  run("Checking balances…", async () => {
    if (await readBalances(savedIds)) {
      showWallet(savedIds);
    } else {
      remember([]);
    }
    report("");
  });
}
