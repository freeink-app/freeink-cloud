// The key of the note is in the address of this page, behind the #. It stays in the browser: this
// page asks the server for nothing, so it cannot tell whether the link still works.

const $ = (selector) => document.querySelector(selector);

const VI = {
  lang: "vi",
  page: "Ghi chú được chia sẻ · FreeInk",
  title: "Có người chia sẻ một ghi chú với bạn",
  intro: "Bạn mở ghi chú bằng FreeInk, một cuốn sổ miễn phí cho máy Windows và Mac. Bạn không cần tài khoản.",
  view: "Xem trên web",
  "view-text": "Bạn đọc được ghi chú ở đó mà không cần cài gì. Muốn viết vào ghi chú, hãy mở bằng FreeInk:",
  "copy-title": "Chép liên kết này",
  copy: "Chép liên kết",
  done: "Đã chép.",
  failed: "Trình duyệt không cho chép. Hãy bấm giữ hoặc bấm chuột phải vào liên kết rồi chọn Sao chép.",
  "open-title": "Mở FreeInk trên máy tính",
  "open-text": "Nếu bạn đang dùng điện thoại, hãy gửi liên kết này sang máy tính của bạn.",
  "paste-title": "Chọn “Mở liên kết chia sẻ” rồi dán vào",
  "paste-text": "Ghi chú sẽ nằm trong danh sách ghi chú của bạn.",
  incomplete: "Liên kết này bị thiếu một phần. Hãy chép lại toàn bộ liên kết từ tin nhắn, đến tận chữ cuối cùng, hoặc nhờ người gửi gửi lại.",
  get: "Tải FreeInk miễn phí",
  note: "Bạn nhận một bản sao của riêng bạn: không ai thấy những gì bạn sửa trong đó. Liên kết chỉ dùng được trong một thời gian. Nếu FreeInk không tìm thấy gì, hãy xin một liên kết mới.",
};
const EN = {
  "copy-title": "Copy this link",
  copy: "Copy the link",
  done: "Copied.",
  failed: "The browser does not allow it. Press and hold the link, or click it with the right button, and choose Copy.",
  "open-title": "Open FreeInk on your computer",
  "open-text": "If you are on a phone, send this link to your computer first.",
  "paste-title": "Choose “Open a shared link” and paste it",
  "paste-text": "The note is then in the list of your notes.",
  incomplete: "A part of this link is missing. Copy the whole link from the message again, up to the last letter, or ask for it once more.",
};

const text = navigator.language?.toLowerCase().startsWith("vi") ? VI : EN;
if (text.lang) document.documentElement.lang = text.lang;
if (text.page) document.title = text.page;
for (const [id, words] of Object.entries(text)) {
  const element = document.getElementById(id);
  if (element) element.textContent = words;
}
if (text === VI) $("#get").href += "?lang=vi";

function show() {
  const is_whole = /^#[0-9a-f]{32}\.[\w-]{43}$/.test(location.hash);
  $("#steps").hidden = !is_whole;
  $("#web").hidden = !is_whole || $("main").dataset.web !== "on";
  $("#view").href = "app/" + location.hash;
  $("#incomplete").hidden = is_whole;
  $("#link").value = location.href;
  $("#copied").textContent = "";
}

$("#link").setAttribute("aria-labelledby", "copy-title");
$("#link").onfocus = () => $("#link").select();
$("#copy").onclick = async () => {
  try {
    await navigator.clipboard.writeText(location.href);
    $("#copied").textContent = text.done;
  } catch {
    $("#link").focus();
    $("#copied").textContent = text.failed;
  }
};
addEventListener("hashchange", show);
show();
