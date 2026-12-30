[English](README.md)

# FreeInk Cloud

Máy chủ đám mây tùy chọn cho [FreeInk](https://github.com/freeink-app/freeink) — ứng dụng viết tay và ghi chú miễn phí. FreeInk Cloud giúp giữ sổ tay cập nhật trên các thiết bị của bạn và lưu lại các phiên bản cũ.

- **Không bắt buộc.** FreeInk vẫn hoạt động đầy đủ khi không dùng đám mây và khi ngoại tuyến.
- **Riêng tư.** Ghi chú được mã hóa ngay trên thiết bị của bạn. Máy chủ lẫn người vận hành đều không thể đọc nội dung.
- **Không sợ mất bài.** Nếu hai thiết bị cùng sửa một trang (kể cả lúc ngoại tuyến), cả hai thay đổi đều được giữ lại. Phần nào không tự gộp được sẽ được lưu vào lịch sử phiên bản trên máy chủ và ứng dụng sẽ báo cho bạn biết. Bạn có thể khôi phục phiên bản cũ hoặc ghi chú đã xóa.
- **Chia sẻ với bất kỳ ai.** Một liên kết mở được bản sao của ghi chú mà không cần tài khoản. Khóa nằm trong liên kết nên máy chủ không đọc được. Liên kết hết hạn sau 7, 30 hoặc 90 ngày, hoặc bất cứ lúc nào bạn muốn. *(Cần FreeInk 1.34 trở lên.)*
- **Tự chạy máy chủ riêng.** Bạn có thể tự cài đặt bằng một câu lệnh với cùng mã nguồn này, không cần phụ thuộc dịch vụ bên thứ ba.

**Trạng thái: mới.** Dùng được từ FreeInk 1.17 trở lên qua mục **••• → FreeInk Cloud…**. Máy chủ chính thức của FreeInk hiện chỉ mở theo lời mời, và bạn có thể gửi yêu cầu ngay trong cửa sổ đó. Bạn cũng có thể kết nối tới máy chủ do mình hoặc người quen tự dựng. Xem thêm [hướng dẫn sử dụng](https://freeink.huythedev.com/guide.html#cloud) cho phần thao tác trong ứng dụng. Nhớ luôn bật tính năng sao lưu tự động cục bộ của FreeInk và đừng bao giờ để bản sao duy nhất trên đám mây.

## Chạy nhanh

```sh
docker compose up -d
docker compose exec server freeink-cloud invite
```

Nếu muốn chạy trực tiếp từ mã nguồn: `cargo run --release -- serve`.

Để cấu hình tên miền, HTTPS, sao lưu, khôi phục và nâng cấp, hãy xem [docs/SELF-HOSTING.vi.md](docs/SELF-HOSTING.vi.md).

## Các lệnh thường dùng

Khi chạy bằng Docker, thêm `docker compose exec server` vào trước các lệnh `freeink-cloud`.

```sh
# Khởi động, tắt và xem log
docker compose up -d                    # Chỉ chạy cục bộ (http://127.0.0.1:8080)
docker compose --profile tls up -d      # Chạy kèm HTTPS tự động qua Caddy
docker compose --profile tls down       # Tắt máy chủ
docker compose logs -f server           # Xem log trực tiếp

# Mã mời và tài khoản
freeink-cloud invite                    # Tạo mã mời mới (hạn 30 ngày)
freeink-cloud invites                   # Xem các mã mời đang còn hạn
freeink-cloud uninvite <code>           # Thu hồi một mã mời
freeink-cloud accounts                  # Xem danh sách tài khoản và dung lượng đang dùng
freeink-cloud quota <user> <MB>         # Đổi giới hạn dung lượng cho tài khoản
freeink-cloud delete <user>             # Xóa tài khoản và ghi chú trên máy chủ
freeink-cloud unlink <link>             # Gỡ một liên kết chia sẻ

# Trang quản trị web (/admin)
freeink-cloud admin                     # Bật /admin và in ra mật khẩu mới
freeink-cloud admin off                 # Tắt trang /admin

# Sao lưu và kiểm tra
freeink-cloud backup                    # Chạy sao lưu ngay (dùng FREEINK_BACKUP_TO)
freeink-cloud restore <path-or-s3>      # Khôi phục bản sao lưu vào thư mục dữ liệu trống
freeink-cloud check                     # Kiểm tra dữ liệu (tự tải lại từ bản sao lưu nếu có)
freeink-cloud health                    # Kiểm tra máy chủ đang chạy có ổn định không
```

## Tài liệu

- [docs/SELF-HOSTING.vi.md](docs/SELF-HOSTING.vi.md) ([English](docs/SELF-HOSTING.md)): hướng dẫn tự chạy máy chủ, sao lưu, khôi phục và nâng cấp
- [docs/DESIGN.md](docs/DESIGN.md) *(tiếng Anh)*: thiết kế hệ thống, lý do lựa chọn kỹ thuật và các giới hạn hiện tại
- [docs/PROTOCOL.md](docs/PROTOCOL.md) *(tiếng Anh)*: đặc tả giao thức cho người viết ứng dụng khách
- [AGENTS.md](AGENTS.md) *(tiếng Anh)*: quy tắc dành cho người đóng góp mã nguồn
- [CONTRIBUTING.md](CONTRIBUTING.md) *(tiếng Anh)*: cách báo lỗi và gửi thay đổi
- [SECURITY.md](SECURITY.md) *(tiếng Anh)*: cách báo lỗ hổng bảo mật một cách kín đáo

## Giấy phép

Máy chủ dùng giấy phép [AGPL-3.0](LICENSE): ai sửa đổi và cung cấp cho người khác dùng thì phải công khai mã nguồn. Hai thư viện client `crates/freeink-sync` và `crates/freeink-library` dùng giấy phép [MIT](crates/freeink-sync/LICENSE) để mọi ứng dụng đều có thể tái sử dụng.
