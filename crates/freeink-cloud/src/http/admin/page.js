// Text from the server only ever becomes text here, never HTML.

const $ = (selector) => document.querySelector(selector);
const DAY = 86400;
let password = sessionStorage.getItem("password"); // until this tab closes
let shown = null; // what is on the page now

function make(name, set = {}, ...inside) {
  const element = Object.assign(document.createElement(name), set);
  element.append(...inside);
  return element;
}

const plural = (n, one) => `${n.toLocaleString("en")} ${one}${n === 1 ? "" : "s"}`;
const sentence = (text) => text[0].toUpperCase() + text.slice(1) + ".";

function size(bytes) {
  const [unit, by] = bytes >= 2 ** 30 ? ["GB", 2 ** 30] : ["MB", 2 ** 20];
  return `${(bytes / by).toLocaleString("en", { maximumFractionDigits: 1 })} ${unit}`;
}

function ago(seconds) {
  if (seconds < 90) return "just now";
  if (seconds < 5400) return `${Math.round(seconds / 60)} minutes ago`;
  if (seconds < 2 * DAY) return `${Math.round(seconds / 3600)} hours ago`;
  return `${Math.floor(seconds / DAY)} days ago`;
}

function meter(part, all, label) {
  const bar = make("progress", { max: Math.max(all, 1), value: Math.min(part, all) });
  bar.classList.toggle("full", part >= all * 0.9);
  bar.setAttribute("aria-label", label);
  return bar;
}

// ---- The server ----

class Refused extends Error {}

async function ask(path, body) {
  const set = { headers: { authorization: `Bearer ${password}` } };
  if (path !== "state") Object.assign(set, { method: "POST", body: JSON.stringify(body ?? {}) });
  let response, answer;
  try {
    response = await fetch(`admin/${path}`, set);
    answer = await response.json();
  } catch {
    throw new Refused("The server does not answer.");
  }
  if (response.status === 401) sign_out(answer.message + ".");
  if (!response.ok) throw new Refused(answer.message + ".");
  if (path === "state") return answer;
  if (answer.Err) throw new Refused(sentence(answer.Err));
  if (answer.Ok === false) throw new Refused("It is not there any more.");
  return answer.Ok;
}

async function refresh() {
  if (!password) return;
  const lost = $("#lost");
  try {
    shown = await ask("state");
    if (!password) return; // signed out meanwhile
    show(shown);
    lost.hidden = true;
  } catch (e) {
    if (!(e instanceof Refused)) throw e;
    if (!password) return; // the sign-in says why
    if (!shown) return sign_out(e.message);
    lost.textContent = `${e.message} The numbers below are old.`;
    lost.hidden = false;
  }
}

// ---- The page ----

function show(state) {
  $("#sign-in").hidden = true;
  $("main").hidden = $("#sign-out").hidden = false;
  $("#version").textContent = state.version;

  const problems = state.problems.map((why) => make("li", { className: "bad" }, sentence(why)));
  const good = make("li", { className: "good" }, "Everything is fine.");
  $("#health").replaceChildren(...(problems.length ? problems : [good]));

  const facts = [];
  const fact = (name, ...inside) => {
    facts.push(make("div", {}, make("dt", {}, name), make("dd", {}, ...inside)));
  };
  const small = (text) => make("small", {}, text);
  const last = state.backup_at ? ago(state.now - state.backup_at) : "None yet";
  fact("Last complete backup", last, small(state.backup_to ?? "FREEINK_BACKUP_TO is not set"));
  if (state.room) {
    const [promised, there] = state.room;
    const text = `${size(promised)} of ${size(there)}`;
    fact("Promised to accounts", text, meter(promised, there, "Promised to accounts"));
  }
  const used = state.accounts.reduce((sum, a) => sum + a.bytes, 0);
  fact("Notes take", size(used), small(`in ${plural(state.accounts.length, "account")}`));
  fact("Connected now", plural(state.waiting, "device"));
  $("#facts").replaceChildren(...facts);

  const focus = document.activeElement?.ariaLabel; // new rows would lose it
  $("#accounts").replaceChildren(...state.accounts.map((a) => account(a, state.now)));
  if (!state.accounts.length) {
    $("#accounts").append(make("tr", {}, make("td", { colSpan: 5 }, "Nobody yet.")));
  }

  const who = {
    invite: "Everybody needs one to make an account.",
    open: "Nobody needs one: everybody can make an account.",
    closed: "Nobody can make an account now, also not with one.",
  };
  $("#who").textContent = who[state.registration] ?? "";
  $("#invites").replaceChildren(...state.invites.map(invitation));

  $("#since").textContent = `Since the server started, ${ago(state.now - state.since)}.`;
  $("#requests").replaceChildren(...requests(state.requests));
  if (focus) document.querySelector(`button[aria-label="${CSS.escape(focus)}"]`)?.focus();
}

function account({ user, bytes, quota, devices, used }, now) {
  const days = used === null ? null : Math.floor((now - used) / DAY);
  const last = days === null ? "No device" : days < 1 ? "Today" : `${plural(days, "day")} ago`;
  const button = (text, onclick) => {
    const it = make("button", { onclick }, text);
    it.setAttribute("aria-label", `${text} ${user}`);
    return it;
  };
  const space = make("td", { className: "space" }, `${size(bytes)} of ${size(quota)}`);
  space.append(meter(bytes, quota, `Space of ${user}`));
  const change = make("td", { className: "actions" });
  change.append(
    button("Space…", () => change_space(user, quota)),
    button("Delete…", () => delete_account(user)),
  );
  return make("tr", {}, make("td", {}, user), space,
    make("td", { className: "number" }, String(devices)), make("td", {}, last), change);
}

function invitation([name, days]) {
  const back = make("button", {}, "Take back");
  back.setAttribute("aria-label", `Take back ${name}`);
  back.onclick = () => act(back, async () => {
    await ask("uninvite", { name });
    $("#code").replaceChildren();
  });
  const left = days < 1 ? "ends today" : `good for ${plural(days, "day")}`;
  return make("li", {}, make("code", {}, `${name}…`), left, back);
}

function requests(all) {
  const routes = new Map();
  for (const [route, status, count, seconds] of all) {
    const sum = routes.get(route) ?? { count: 0, refused: 0, failed: 0, seconds: 0 };
    sum.count += count;
    sum.seconds += seconds;
    if (status >= 500) sum.failed += count;
    else if (status >= 400) sum.refused += count;
    routes.set(route, sum);
  }
  const sorted = [...routes].sort(([, a], [, b]) => b.count - a.count);
  const number = (text) => make("td", { className: "number" }, text.toLocaleString("en"));
  return sorted.map(([route, r]) => {
    // These wait for news on purpose.
    const ms = ((r.seconds / r.count) * 1000).toLocaleString("en", { maximumSignificantDigits: 2 });
    const mean = route.endsWith("?wait") ? "waits" : `${ms} ms`;
    return make("tr", {}, make("td", {}, make("code", {}, route)),
      number(r.count), number(r.refused), number(r.failed), number(mean));
  });
}

// ---- What the administrator does ----

/// Does it once, and shows what came of it.
async function act(button, what) {
  button.disabled = true;
  try {
    await what();
  } catch (e) {
    if (!(e instanceof Refused)) throw e;
    $("#code").replaceChildren(make("span", { className: "wrong" }, e.message));
  } finally {
    button.disabled = false;
  }
  await refresh();
}

$("#invite").onclick = (event) => act(event.target, async () => {
  const code = await ask("invite");
  $("#code").replaceChildren(make("code", {}, code), make("br"),
    "Give it to one person. It is shown only now.");
});

function open_dialog({ title, text, label, value, ok, danger, set, done }) {
  const field = $("#ask-value");
  $("#ask-title").textContent = title;
  $("#ask-text").textContent = text;
  $("#ask label").textContent = label;
  $("#ask .wrong").textContent = "";
  field.type = "text";
  for (const name of ["min", "max", "step"]) field.removeAttribute(name);
  Object.assign(field, { value, ...set });
  $("#ok").textContent = ok;
  $("#ok").className = danger ? "danger" : "main";
  $("#ask").onsubmit = async (event) => {
    event.preventDefault();
    $("#ok").disabled = true;
    try {
      await done(field.value);
      $("dialog").close();
    } catch (e) {
      if (!(e instanceof Refused)) throw e;
      $("#ask .wrong").textContent = e.message;
    } finally {
      $("#ok").disabled = false;
    }
    await refresh();
  };
  $("dialog").showModal();
  field.select();
}

$("#cancel").onclick = () => $("dialog").close();

function change_space(user, quota) {
  open_dialog({
    title: `Space of ${user}`,
    text: "With less than it uses now, the account keeps its notes and cannot add any.",
    label: "MB",
    value: Math.round(quota / 2 ** 20),
    ok: "Change",
    set: { type: "number", min: 0, max: 2 ** 32 - 1, step: 1 },
    done: (mb) => ask("quota", { user, mb: Number(mb) }),
  });
}

function delete_account(user) {
  open_dialog({
    title: `Delete ${user}`,
    text: "This deletes the account and its notes from the server, for good. Its devices keep "
      + "their notes. Backups have the account until they expire.",
    label: "Type the name of the user",
    value: "",
    ok: "Delete",
    danger: true,
    done: async (typed) => {
      if (typed.trim().toLowerCase() !== user) throw new Refused("This is another name.");
      await ask("delete", { user });
    },
  });
}

// ---- Signing in ----

function sign_out(why = "") {
  password = shown = null;
  sessionStorage.removeItem("password");
  $("dialog").close();
  $("#code").replaceChildren();
  $("main").hidden = $("#sign-out").hidden = true;
  $("#sign-in .wrong").textContent = why;
  $("#sign-in").hidden = false;
  $("#password").focus();
}

$("#sign-out").onclick = () => sign_out();

$("#sign-in").onsubmit = async (event) => {
  event.preventDefault();
  password = $("#password").value.trim();
  await refresh();
  if (!shown) return;
  sessionStorage.setItem("password", password);
  $("#password").value = "";
};

if (password) refresh();
else sign_out();
setInterval(() => document.hidden || !shown || refresh(), 30_000);
document.addEventListener("visibilitychange", () => document.hidden || !shown || refresh());
