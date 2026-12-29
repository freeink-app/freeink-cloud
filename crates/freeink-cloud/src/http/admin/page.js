// Text from the server only ever becomes text here, never HTML.

const $ = (selector) => document.querySelector(selector);
const DAY = 86400;
let password = sessionStorage.getItem("password"); // until this tab closes
let shown = null; // what is on the page now

const TEXT = {
  en: {
    switchLang: "Tiếng Việt",
    switchLangAria: "Chuyển sang tiếng Việt",
    signOut: "Sign out",
    passwordLabel: "Admin password",
    signIn: "Sign in",
    signInHintPrefix: "Run ",
    signInHintSuffix: " to generate a new password.",
    stateLabel: "Server status",
    accountsTitle: "Accounts",
    thUser: "User",
    thSpace: "Quota",
    thDevices: "Devices",
    thLinks: "Links",
    thLast: "Last active",
    thActions: "Actions",
    invitesTitle: "Invitations",
    newInvite: "New invitation",
    requestsTitle: "Requests",
    thRoute: "Route",
    thCount: "Total",
    thRefused: "Rejected",
    thFailed: "Errors",
    thMean: "Avg time",
    cancel: "Cancel",
    justNow: "just now",
    minutesAgo: (n) => `${n} min ago`,
    hoursAgo: (n) => `${n} hr ago`,
    daysAgo: (n) => `${n} ${n === 1 ? "day" : "days"} ago`,
    noAnswer: "Unable to reach the server.",
    notThere: "This item no longer exists.",
    staleData: (msg) => `${msg} Showing previously loaded data.`,
    allGood: "All systems healthy.",
    lastBackup: "Last complete backup",
    noBackupYet: "None yet",
    backupNotSet: "FREEINK_BACKUP_TO is not set",
    promisedSpace: "Allocated quota",
    of: (a, b) => `${a} of ${b}`,
    notesTake: "Storage used",
    inAccounts: (n) => `across ${n} ${n === 1 ? "account" : "accounts"}`,
    connectedNow: "Connected now",
    devicesCount: (n) => `${n} ${n === 1 ? "device" : "devices"}`,
    noAccounts: "No accounts yet.",
    who: {
      invite: "An invitation code is required to create an account.",
      open: "Open registration: anyone can create an account without an invitation.",
      closed: "Registration is closed: no new accounts can be created right now.",
    },
    since: (when) => `Since server startup (${when}).`,
    noDevice: "No devices",
    today: "Today",
    spaceOf: (user) => `Quota for ${user}`,
    quotaBtn: "Quota…",
    deleteBtn: "Delete…",
    revokeBtn: "Revoke",
    endsToday: "expires today",
    validFor: (n) => `valid for ${n} ${n === 1 ? "day" : "days"}`,
    waits: "waiting",
    inviteShownOnce: "Share this code with one person. It is only shown once.",
    quotaDialogTitle: (user) => `Storage quota for ${user}`,
    quotaDialogText: "If lower than current usage, the user keeps existing notes but cannot upload new changes.",
    quotaDialogLabel: "Quota (MB)",
    quotaDialogOk: "Save",
    deleteDialogTitle: (user) => `Delete ${user}`,
    deleteDialogText: "This permanently removes the account and its notes from the server. Notes already on the user's devices stay there. Backups retain this account until they expire.",
    deleteDialogLabel: "Type the username to confirm",
    deleteDialogOk: "Delete",
    wrongName: "The username does not match.",
    unlinkBtn: "End a share link…",
    unlinkDialogTitle: "End a share link",
    unlinkDialogText: "Nobody can open the note with this link any more. The note itself stays in the account. Whoever opened it before keeps their copy.",
    unlinkDialogLabel: "Link, or the 32 letters and digits after the #",
    unlinkDialogOk: "End link",
    wrongLink: "This is not a share link.",
    translate: (msg) => msg,
  },
  vi: {
    switchLang: "English",
    switchLangAria: "Switch to English",
    signOut: "Đăng xuất",
    passwordLabel: "Mật khẩu quản trị",
    signIn: "Đăng nhập",
    signInHintPrefix: "Chạy lệnh ",
    signInHintSuffix: " để tạo mật khẩu mới.",
    stateLabel: "Trạng thái máy chủ",
    accountsTitle: "Tài khoản",
    thUser: "Người dùng",
    thSpace: "Dung lượng",
    thDevices: "Thiết bị",
    thLinks: "Liên kết",
    thLast: "Lần dùng cuối",
    thActions: "Thao tác",
    invitesTitle: "Mã mời",
    newInvite: "Tạo mã mời",
    requestsTitle: "Thống kê yêu cầu",
    thRoute: "Đường dẫn",
    thCount: "Tổng",
    thRefused: "Bị từ chối",
    thFailed: "Lỗi",
    thMean: "TB thời gian",
    cancel: "Hủy",
    justNow: "vừa xong",
    minutesAgo: (n) => `${n} phút trước`,
    hoursAgo: (n) => `${n} giờ trước`,
    daysAgo: (n) => `${n} ngày trước`,
    noAnswer: "Không kết nối được với máy chủ.",
    notThere: "Mục này không còn tồn tại.",
    staleData: (msg) => `${msg} Dữ liệu bên dưới có thể đã cũ.`,
    allGood: "Mọi thứ hoạt động bình thường.",
    lastBackup: "Bản sao lưu đầy đủ gần nhất",
    noBackupYet: "Chưa có",
    backupNotSet: "Chưa đặt FREEINK_BACKUP_TO",
    promisedSpace: "Tổng dung lượng đã cấp",
    of: (a, b) => `${a} / ${b}`,
    notesTake: "Dung lượng đang dùng",
    inAccounts: (n) => `trên ${n} tài khoản`,
    connectedNow: "Đang kết nối",
    devicesCount: (n) => `${n} thiết bị`,
    noAccounts: "Chưa có tài khoản nào.",
    who: {
      invite: "Cần có mã mời để tạo tài khoản mới.",
      open: "Đăng ký mở: ai cũng có thể tạo tài khoản không cần mã mời.",
      closed: "Đã khóa đăng ký: hiện không thể tạo thêm tài khoản.",
    },
    since: (when) => `Tính từ lúc máy chủ khởi động (${when}).`,
    noDevice: "Chưa có thiết bị",
    today: "Hôm nay",
    spaceOf: (user) => `Dung lượng của ${user}`,
    quotaBtn: "Dung lượng…",
    deleteBtn: "Xóa…",
    revokeBtn: "Thu hồi",
    endsToday: "hết hạn hôm nay",
    validFor: (n) => `còn hạn ${n} ngày`,
    waits: "đang chờ",
    inviteShownOnce: "Gửi mã này cho một người dùng. Mã chỉ hiển thị đúng một lần.",
    quotaDialogTitle: (user) => `Dung lượng của ${user}`,
    quotaDialogText: "Nếu thấp hơn mức đang dùng, người dùng vẫn giữ được ghi chú cũ nhưng không thể tải thêm thay đổi mới.",
    quotaDialogLabel: "Giới hạn (MB)",
    quotaDialogOk: "Lưu",
    deleteDialogTitle: (user) => `Xóa tài khoản ${user}`,
    deleteDialogText: "Thao tác này xóa vĩnh viễn tài khoản và ghi chú khỏi máy chủ. Ghi chú đang có trên thiết bị của người dùng vẫn giữ nguyên. Bản sao lưu còn giữ tài khoản này cho đến khi hết hạn.",
    deleteDialogLabel: "Nhập lại tên người dùng để xác nhận",
    deleteDialogOk: "Xóa",
    wrongName: "Tên người dùng không khớp.",
    unlinkBtn: "Gỡ liên kết chia sẻ…",
    unlinkDialogTitle: "Gỡ liên kết chia sẻ",
    unlinkDialogText: "Không ai mở được ghi chú bằng liên kết này nữa. Ghi chú vẫn còn trong tài khoản. Ai đã mở trước đó vẫn giữ bản sao của họ.",
    unlinkDialogLabel: "Liên kết, hoặc 32 chữ và số sau dấu #",
    unlinkDialogOk: "Gỡ liên kết",
    wrongLink: "Đây không phải liên kết chia sẻ.",
    translate: (msg) => {
      const lower = msg.toLowerCase();
      if (lower.includes("incorrect password") || lower.includes("password is wrong")) {
        return "Mật khẩu không đúng";
      }
      if (lower.includes("disk is almost full") || lower.includes("disk is full")) {
        return "Ổ đĩa gần đầy. Máy chủ tạm ngừng nhận tệp mới";
      }
      if (lower.includes("allocated quotas exceed") || lower.includes("could fill the disk")) {
        return "Tổng dung lượng đã cấp vượt quá chỗ trống ổ đĩa. Hãy giảm FREEINK_QUOTA_MB";
      }
      if (lower.includes("objects are missing or damaged")) {
        return "Phát hiện tệp dữ liệu bị thiếu hoặc hỏng";
      }
      const backupMatch = lower.match(/no complete backup in the last (\d+) days?/);
      if (backupMatch) {
        return `Chưa có bản sao lưu đầy đủ trong ${backupMatch[1]} ngày qua`;
      }
      const quotaMatch = msg.match(
        /all accounts together could then need ([\d.]+ GB), and the disk has ([\d.]+ GB)/i,
      );
      if (quotaMatch) {
        return `Tổng dung lượng các tài khoản sẽ cần tới ${quotaMatch[1]}, nhưng ổ đĩa chỉ có ${quotaMatch[2]} cho các tài khoản. Hãy giảm FREEINK_QUOTA_MB, thu hồi bớt mã mời hoặc nâng cấp ổ đĩa`;
      }
      return msg;
    },
  },
};

function saved_lang() {
  const stored = localStorage.getItem("freeink-admin-lang");
  if (stored === "en" || stored === "vi") return stored;
  return navigator.language?.toLowerCase().startsWith("vi") ? "vi" : "en";
}

let lang = saved_lang();
const t = () => TEXT[lang];
const locale = () => (lang === "vi" ? "vi" : "en");

function make(name, set = {}, ...inside) {
  const element = Object.assign(document.createElement(name), set);
  element.append(...inside);
  return element;
}

function sentence(text) {
  const translated = t().translate(String(text ?? ""));
  const trimmed = translated.replace(/\.+$/, "");
  return trimmed ? trimmed[0].toUpperCase() + trimmed.slice(1) + "." : "";
}

function size(bytes) {
  const [unit, by] = bytes >= 2 ** 30 ? ["GB", 2 ** 30] : ["MB", 2 ** 20];
  return `${(bytes / by).toLocaleString(locale(), { maximumFractionDigits: 1 })} ${unit}`;
}

function ago(seconds) {
  if (seconds < 90) return t().justNow;
  if (seconds < 5400) return t().minutesAgo(Math.round(seconds / 60));
  if (seconds < 2 * DAY) return t().hoursAgo(Math.round(seconds / 3600));
  return t().daysAgo(Math.floor(seconds / DAY));
}

function meter(part, all, label) {
  const bar = make("progress", { max: Math.max(all, 1), value: Math.min(part, all) });
  bar.classList.toggle("full", part >= all * 0.9);
  bar.setAttribute("aria-label", label);
  return bar;
}

function apply_language() {
  const s = t();
  document.documentElement.lang = lang;
  const langBtn = $("#lang");
  langBtn.textContent = s.switchLang;
  langBtn.setAttribute("aria-label", s.switchLangAria);
  $("#sign-out").textContent = s.signOut;
  $("#password-label").textContent = s.passwordLabel;
  $("#sign-in-btn").textContent = s.signIn;
  $("#sign-in-hint").replaceChildren(
    s.signInHintPrefix,
    make("code", {}, "freeink-cloud admin"),
    s.signInHintSuffix,
  );
  $("#state-section").setAttribute("aria-label", s.stateLabel);
  $("#accounts-title").textContent = s.accountsTitle;
  $("#th-user").textContent = s.thUser;
  $("#th-space").textContent = s.thSpace;
  $("#th-devices").textContent = s.thDevices;
  $("#th-links").textContent = s.thLinks;
  $("#unlink").textContent = s.unlinkBtn;
  $("#th-last").textContent = s.thLast;
  $("#th-actions").textContent = s.thActions;
  $("#invites-title").textContent = s.invitesTitle;
  $("#invite").textContent = s.newInvite;
  $("#requests-title").textContent = s.requestsTitle;
  $("#th-route").textContent = s.thRoute;
  $("#th-count").textContent = s.thCount;
  $("#th-refused").textContent = s.thRefused;
  $("#th-failed").textContent = s.thFailed;
  $("#th-mean").textContent = s.thMean;
  $("#cancel").textContent = s.cancel;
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
    throw new Refused(t().noAnswer);
  }
  const message = () =>
    typeof answer?.message === "string" && answer.message ? sentence(answer.message) : t().noAnswer;
  if (response.status === 401) sign_out(message());
  if (!response.ok) throw new Refused(message());
  if (path === "state") return answer;
  if (answer.Err) throw new Refused(sentence(answer.Err));
  if (answer.Ok === false) throw new Refused(t().notThere);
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
    lost.textContent = t().staleData(e.message);
    lost.hidden = false;
  }
}

// ---- The page ----

function show(state) {
  const s = t();
  $("#sign-in").hidden = true;
  $("main").hidden = $("#sign-out").hidden = false;
  $("#version").textContent = state.version;

  const problems = state.problems.map((why) => make("li", { className: "bad" }, sentence(why)));
  const good = make("li", { className: "good" }, s.allGood);
  $("#health").replaceChildren(...(problems.length ? problems : [good]));

  const facts = [];
  const fact = (name, ...inside) => {
    facts.push(make("div", {}, make("dt", {}, name), make("dd", {}, ...inside)));
  };
  const small = (text) => make("small", {}, text);
  const last = state.backup_at ? ago(state.now - state.backup_at) : s.noBackupYet;
  fact(s.lastBackup, last, small(state.backup_to ?? s.backupNotSet));
  if (state.room) {
    const [promised, there] = state.room;
    fact(s.promisedSpace, s.of(size(promised), size(there)), meter(promised, there, s.promisedSpace));
  }
  const used = state.accounts.reduce((sum, a) => sum + a.bytes, 0);
  fact(s.notesTake, size(used), small(s.inAccounts(state.accounts.length)));
  fact(s.connectedNow, s.devicesCount(state.waiting));
  $("#facts").replaceChildren(...facts);

  const focus = document.activeElement?.ariaLabel; // new rows would lose it
  $("#accounts").replaceChildren(...state.accounts.map((a) => account(a, state.now)));
  if (!state.accounts.length) {
    $("#accounts").append(make("tr", {}, make("td", { colSpan: 6 }, s.noAccounts)));
  }

  $("#who").textContent = s.who[state.registration] ?? "";
  $("#invites").replaceChildren(...state.invites.map(invitation));

  $("#since").textContent = s.since(ago(state.now - state.since));
  $("#requests").replaceChildren(...requests(state.requests));
  if (focus) document.querySelector(`button[aria-label="${CSS.escape(focus)}"]`)?.focus();
}

function account({ user, bytes, quota, devices, links, used }, now) {
  const s = t();
  const days = used === null ? null : Math.floor((now - used) / DAY);
  const last = days === null ? s.noDevice : days < 1 ? s.today : s.daysAgo(days);
  const button = (text, onclick) => {
    const it = make("button", { onclick }, text);
    it.setAttribute("aria-label", `${text} ${user}`);
    return it;
  };
  const space = make("td", { className: "space" }, s.of(size(bytes), size(quota)));
  space.append(meter(bytes, quota, s.spaceOf(user)));
  const change = make("td", { className: "actions" });
  change.append(
    button(s.quotaBtn, () => change_space(user, quota)),
    button(s.deleteBtn, () => delete_account(user)),
  );
  return make("tr", {}, make("td", {}, user), space,
    make("td", { className: "number" }, String(devices)),
    make("td", { className: "number" }, String(links)), make("td", {}, last), change);
}

function invitation([name, days]) {
  const s = t();
  const back = make("button", {}, s.revokeBtn);
  back.setAttribute("aria-label", `${s.revokeBtn} ${name}`);
  back.onclick = () => act(back, async () => {
    await ask("uninvite", { name });
    $("#code").replaceChildren();
  });
  const left = days < 1 ? s.endsToday : s.validFor(days);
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
  const number = (text) => make("td", { className: "number" }, text.toLocaleString(locale()));
  return sorted.map(([route, r]) => {
    // These wait for news on purpose.
    const ms = ((r.seconds / r.count) * 1000).toLocaleString(locale(), { maximumSignificantDigits: 2 });
    const mean = route.endsWith("?wait") ? t().waits : `${ms} ms`;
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
  $("#code").replaceChildren(make("code", {}, code), make("br"), t().inviteShownOnce);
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
  const s = t();
  open_dialog({
    title: s.quotaDialogTitle(user),
    text: s.quotaDialogText,
    label: s.quotaDialogLabel,
    value: Math.round(quota / 2 ** 20),
    ok: s.quotaDialogOk,
    set: { type: "number", min: 0, max: 2 ** 32 - 1, step: 1 },
    done: (mb) => ask("quota", { user, mb: Number(mb) }),
  });
}

function delete_account(user) {
  const s = t();
  open_dialog({
    title: s.deleteDialogTitle(user),
    text: s.deleteDialogText,
    label: s.deleteDialogLabel,
    value: "",
    ok: s.deleteDialogOk,
    danger: true,
    done: async (typed) => {
      if (typed.trim().toLowerCase() !== user) throw new Refused(s.wrongName);
      await ask("delete", { user });
    },
  });
}

$("#unlink").onclick = () => {
  const s = t();
  open_dialog({
    title: s.unlinkDialogTitle,
    text: s.unlinkDialogText,
    label: s.unlinkDialogLabel,
    value: "",
    ok: s.unlinkDialogOk,
    danger: true,
    done: async (typed) => {
      // Only the id goes to the server. The key behind the dot would open the note.
      const [id] = typed.trim().split("#").pop().split(".");
      if (!/^[0-9a-f-]{32,36}$/i.test(id)) throw new Refused(s.wrongLink);
      await ask("unlink", { link: id });
    },
  });
};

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

$("#lang").onclick = () => {
  lang = lang === "en" ? "vi" : "en";
  localStorage.setItem("freeink-admin-lang", lang);
  apply_language();
  $("#sign-in .wrong").textContent = ""; // it is in the other language
  if (shown) show(shown);
};

$("#sign-in").onsubmit = async (event) => {
  event.preventDefault();
  password = $("#password").value.trim();
  await refresh();
  if (!shown) return;
  sessionStorage.setItem("password", password);
  $("#password").value = "";
};

apply_language();
if (password) refresh();
else sign_out();
setInterval(() => document.hidden || !shown || refresh(), 30_000);
document.addEventListener("visibilitychange", () => document.hidden || !shown || refresh());
