[English](SELF-HOSTING.md)

# Hướng dẫn tự chạy FreeInk Cloud

FreeInk Cloud chỉ là một chương trình duy nhất kèm một thư mục dữ liệu. Ghi chú được mã hóa ngay trên thiết bị trước khi gửi đi, máy chủ không thể đọc được — vì vậy **nếu người dùng quên cả mật khẩu lẫn mã khôi phục thì không ai lấy lại được tài khoản**, kể cả bạn.

Yêu cầu tối thiểu: 1 nhân CPU, 512 MB RAM và ổ cứng cục bộ đủ chỗ cho dữ liệu (mặc định 2 GB mỗi tài khoản). Không đặt cơ sở dữ liệu lên ổ mạng (network share). Nếu kết nối từ thiết bị khác ngoài máy này, bạn cần tên miền có HTTPS vì ứng dụng chỉ cho phép HTTP thường trên `localhost` / `127.0.0.1`.

Xem mục [Thiết lập máy chủ công khai từng bước](#thiết-lập-máy-chủ-công-khai-từng-bước) để đi từ một máy chủ VPS trắng đến khi chạy hoàn chỉnh có sao lưu và cảnh báo.

## Bắt đầu nhanh

Với Docker (Compose 2.24 trở lên):

```sh
git clone https://github.com/freeink-app/freeink-cloud && cd freeink-cloud
cp .env.example .env                      # điền DOMAIN và nơi lưu bản sao lưu
docker compose --profile tls up -d        # Caddy tự xin và gia hạn chứng chỉ HTTPS
docker compose exec server freeink-cloud invite
```

Lệnh này tải image đúng phiên bản ghi trong `compose.yaml` (hỗ trợ cả Intel/AMD và ARM). Thêm `--build` nếu muốn tự build từ mã nguồn (cần hơn 512 MB RAM).

Nếu bỏ `--profile tls`, máy chủ chỉ lắng nghe ở `http://127.0.0.1:8080`, phù hợp để thử nghiệm cục bộ hoặc đặt sau reverse proxy riêng của bạn.

Nếu không dùng Docker, bạn có thể cài bằng Rust (đã kiểm thử với bản 1.100):

```sh
cargo install --locked --git https://github.com/freeink-app/freeink-cloud freeink-cloud
FREEINK_DATA=/var/lib/freeink-cloud freeink-cloud serve
```

Nếu dùng reverse proxy riêng, hãy cho phép kích thước body tới 8 MB, thời gian chờ tối thiểu 30 giây (thiết bị giữ kết nối mở để nhận tin cập nhật; đa số proxy mặc định 60 giây), và nối địa chỉ IP của client vào header `X-Forwarded-For`. Sau đó đặt `FREEINK_BEHIND_PROXY=1`. Khi không dùng proxy, giữ nguyên `0` để người khác không thể giả mạo IP nhằm né giới hạn tốc độ.

## Thiết lập máy chủ công khai từng bước

Hướng dẫn này viết cho Ubuntu 24.04 trên một máy chủ VPS có IP công khai. CI kiểm tra các lệnh Docker trên mỗi thay đổi, nhưng toàn bộ danh sách này chưa được chạy thử từ đầu đến cuối trên một VPS mới.

**1. Chọn cấu hình máy chủ.** Ổ cứng là yếu tố chính vì tổng giới hạn dung lượng của mọi tài khoản phải vừa với ổ đĩa. Máy chủ sẽ từ chối tạo mã mời mới nếu không còn đủ chỗ.

| Số tài khoản | `FREEINK_QUOTA_MB` | Ổ cứng | RAM | CPU |
|---|---|---|---|---|
| 10 | 2048 | 40 GB | 1 GB | 1 nhân |
| 50 | 1024 | 80 GB | 2 GB | 2 nhân |
| 200 | 512 | 160 GB | 2 GB | 2 nhân |

Một trang viết tay đầy (300 nét) tốn khoảng 130 KB, nên 1 GB chứa được khoảng 8.000 trang (ít hơn nếu tính cả lịch sử phiên bản). Bạn có thể chỉnh dung lượng riêng cho từng người bằng lệnh `quota`. CPU và RAM tốn rất ít: khi thử nghiệm với 200 người viết cùng lúc, máy chủ chỉ dùng 46 MB RAM và 1/5 nhân Apple M5 (ước tính nhân VPS thuê chậm hơn khoảng 4 lần). Bạn nên chuẩn bị thêm dung lượng tương đương ở một nhà cung cấp khác để lưu bản sao lưu.

**2. Bảo mật máy chủ.** Đăng nhập bằng SSH key rồi chạy:

```sh
apt update && apt upgrade -y && apt install -y docker.io docker-compose-v2 git ufw unattended-upgrades
sed -i 's/^#\?PasswordAuthentication.*/PasswordAuthentication no/' /etc/ssh/sshd_config
sshd -T | grep passwordauthentication      # phải hiện "no"; nếu không hãy kiểm tra /etc/ssh/sshd_config.d/
systemctl restart ssh                      # giữ nguyên cửa sổ này, mở cửa sổ mới thử đăng nhập lại
ufw allow 22/tcp && ufw allow 80/tcp && ufw allow 443 && ufw enable
```

Docker mở cổng bỏ qua `ufw`, nhưng ở đây không sao vì chỉ có Caddy mở ra ngoài, còn máy chủ FreeInk chỉ lắng nghe ở `127.0.0.1`. Tuyệt đối không đổi dòng đó trong `compose.yaml` thành `8080:8080`.

**3. Trỏ tên miền về máy chủ:** tạo bản ghi `A` cho IPv4 (và `AAAA` nếu có IPv6). Chờ đến khi `dig +short notes.example.org` trả về đúng IP của máy chủ. Caddy sẽ tự xin và gia hạn chứng chỉ HTTPS miễn là cổng 80 hoặc 443 truy cập được từ internet.

**4. Chuẩn bị nơi lưu bản sao lưu ở nhà cung cấp khác** để một sự cố thanh toán, lộ mật khẩu hay hỏng ổ cứng không làm mất cả hai. Dịch vụ nào hỗ trợ S3 đều dùng được. Tạo một bucket riêng tư và một khóa truy cập chỉ dành riêng cho bucket đó. Nên bật tính năng lưu phiên bản (versioning) hoặc khóa chống xóa nếu có.

**5. Cấu hình biến môi trường.** Tải bản [phát hành](https://github.com/freeink-app/freeink-cloud/releases) mới nhất:

```sh
git clone https://github.com/freeink-app/freeink-cloud /opt/freeink-cloud && cd /opt/freeink-cloud
git checkout v<số-phiên-bản>
cp .env.example .env && chmod 600 .env && nano .env
```

Điền `DOMAIN`, `FREEINK_QUOTA_MB`, `FREEINK_BACKUP_TO=s3://<bucket>/freeink`, `FREEINK_BACKUP_HOURS=1` cùng các biến `AWS_ENDPOINT_URL`, `AWS_REGION`, `AWS_ACCESS_KEY_ID` và `AWS_SECRET_ACCESS_KEY` của bucket. Giữ `FREEINK_REGISTRATION=invite`. Lưu lại một bản sao của file `.env` trong trình quản lý mật khẩu — bạn sẽ cần nó để khôi phục nếu máy chủ gặp sự cố.

**6. Khởi động và kiểm tra từ máy khác:**

```sh
docker compose --profile tls up -d --wait
docker compose exec server freeink-cloud backup    # phải in ra "Wrote …"
curl https://notes.example.org/health/backup       # phải trả về "ok"
docker compose exec server freeink-cloud invite    # tạo mã mời cho chính bạn
```

**7. Thử khôi phục ngay bây giờ và định kỳ vài tháng một lần.** Lệnh dưới đây khôi phục bản sao lưu mới nhất vào một volume tạm cạnh máy chủ đang chạy, kiểm tra mọi dữ liệu bên trong rồi xóa volume tạm đó. Bạn cần trống tối thiểu bằng dung lượng bản sao lưu.

```sh
docker compose run --rm -v freeink-try:/data server restore s3://<bucket>/freeink
docker compose run --rm -v freeink-try:/data server check
docker volume rm freeink-try
```

Cách kiểm tra chắc chắn nhất là mở thử một ghi chú từ bản khôi phục. Trước khi xóa volume, chạy thử trên cổng cục bộ:

```sh
docker compose run --rm -v freeink-try:/data -p 127.0.0.1:8081:8080 \
  -e FREEINK_BACKUP_TO= -e FREEINK_REGISTRATION=closed server
```

**Tuyệt đối không bỏ `FREEINK_BACKUP_TO=`.** Bản khôi phục có cùng danh tính với máy chủ thật nên nếu không tắt sao lưu, nó sẽ ghi đè vào cùng nơi lưu bản sao lưu mà bạn không hề hay biết. Hãy đăng nhập bằng tài khoản thử nghiệm trên một ứng dụng FreeInk chưa có ghi chú cục bộ.

**8. Đặt cảnh báo từ bên ngoài** cho hai đường dẫn kiểm tra sức khỏe ở mục [Theo dõi và cảnh báo](#theo-dõi-và-cảnh-báo). Thử tắt máy chủ vài phút để chắc chắn thông báo cảnh báo thực sự hoạt động.

**9. Theo dõi bản cập nhật mới**, xem mục [Nâng cấp](#nâng-cấp).

**Nếu mất máy chủ:** làm lại bước 2, 3 và 5 trên máy mới với file `.env` cũ. Trước bước 6, chạy `docker compose run --rm server restore s3://<bucket>/freeink`. Nếu lỡ quên và khởi động trống thì dữ liệu cũ vẫn an toàn vì máy chủ mới sẽ từ chối ghi đè vào bản sao lưu của máy chủ khác. Khi đó hãy tắt bằng `docker compose --profile tls down`, xóa volume trống `docker volume rm freeink-cloud_data` rồi khôi phục lại. Mọi người dùng sẽ cần đăng nhập lại. Nếu máy chủ cũ hoạt động trở lại, tuyệt đối không bật FreeInk Cloud trên máy đó nữa để tránh hai máy cùng ghi vào một bản sao lưu.

## Tài khoản và mã mời

Mặc định, người dùng mới cần có mã mời (dùng một lần, hết hạn sau 30 ngày). Đặt `FREEINK_REGISTRATION=open` để mở đăng ký tự do, hoặc `closed` để tạm khóa đăng ký.

```sh
freeink-cloud invite                 # tạo mã mời mới
freeink-cloud invites                # liệt kê các mã mời còn hạn (tiền tố mã và số ngày còn lại)
freeink-cloud uninvite <invitation>  # thu hồi mã mời bằng mã đầy đủ hoặc tiền tố trong danh sách
freeink-cloud accounts               # xem danh sách tài khoản, dung lượng dùng và tổng quota
freeink-cloud quota <user> <MB>      # đổi dung lượng tối đa cho một tài khoản
freeink-cloud delete <user>          # xóa tài khoản và toàn bộ ghi chú trên máy chủ
freeink-cloud unlink <link>          # gỡ một liên kết chia sẻ
```

Với Docker, thêm `docker compose exec server` vào trước mỗi lệnh. Các lệnh này chạy được ngay cả khi máy chủ đang hoạt động.

Máy chủ không lưu thông tin mã mời được tạo cho ai. Nếu muốn thu hồi đúng mã sau này, hãy ghi chú lại khi vừa tạo xong.

**Tổng quota không thể vượt quá dung lượng ổ đĩa.** Lệnh tạo mã mời hoặc tăng quota sẽ bị từ chối nếu tổng quota của mọi tài khoản và mã mời còn hạn vượt quá phần ổ đĩa khả dụng (90% ổ đĩa trừ đi 512 MB dự phòng cho bản sao database, log và hệ điều hành). Nếu bạn hạ `FREEINK_QUOTA_MB` xuống thấp hơn mức người dùng đang chiếm, họ vẫn giữ được ghi chú cũ nhưng không gửi thêm thay đổi mới lên được. Khi lưu đối tượng mã hóa trên `s3://`, giới hạn ổ đĩa này không áp dụng (chi phí lưu trữ sẽ tăng theo mức sử dụng).

Tài khoản đầy dung lượng vẫn dùng bình thường trên thiết bị, các thay đổi mới nằm chờ cho đến khi có thêm chỗ trống (khi phiên bản cũ hoặc ghi chú đã xóa hết hạn lưu trữ). Ứng dụng khách cũng có thể xóa hẳn phiên bản cũ ngay lập tức, dù hiện tại ứng dụng FreeInk chưa có nút đó. Ghi chú Word tốn nhiều chỗ nhất vì mỗi lần lưu phiên bản mới đều gửi lại toàn bộ nội dung văn bản. Hình ảnh chỉ gửi một lần (trừ file dưới 1 MB được gửi nguyên khối), nên các phiên bản nặng sẽ được giữ trong thời gian ngắn hơn. Mức sử dụng tính theo dung lượng thực trên đĩa: tối thiểu 4 KB cho mỗi tệp và 160 byte cho mỗi dòng trong cơ sở dữ liệu.

### Liên kết chia sẻ

Người dùng có thể chia sẻ một bản sao của ghi chú bằng liên kết. Ai có liên kết đều mở được trong 7, 30 hoặc 90 ngày mà không cần tài khoản. Khóa giải mã nằm ở phần sau dấu `#`, phần này không bao giờ được gửi tới máy chủ, nên bạn cũng không đọc được ghi chú đã chia sẻ. Nếu có [bản web](#bản-web), liên kết mở ngay ở đó. Nếu không, trang `/s` hướng dẫn người nhận cách mở liên kết bằng FreeInk.

- **Nếu có người khiếu nại về một liên kết**, hãy gỡ nó bằng `freeink-cloud unlink <link>` hoặc trên trang quản trị. Dùng 32 chữ và số nằm giữa dấu `#` và dấu chấm. **Đừng lưu phần sau dấu chấm: đó là khóa để đọc ghi chú.** Ai đã mở trước đó vẫn giữ bản sao của họ.
- Bản chia sẻ tính vào quota của người chia sẻ. Mỗi tài khoản có tối đa 50 liên kết, mỗi liên kết tối đa 200 MB, và tất cả liên kết của một tài khoản gửi đi tối đa 5 GB mỗi ngày.
- Đặt `FREEINK_LINKS=off` để tắt tính năng này, kể cả các liên kết đang có.
- **Sau khi chạy `restore` hoặc `repair`, mọi liên kết đều mất**, vì chủ ghi chú có thể đã gỡ một liên kết trong thời gian đó. Người dùng cần tạo liên kết mới.

### Trang quản trị web (`/admin`)

Trang này cho phép bạn xem trực tiếp trên trình duyệt: trạng thái máy chủ, bản sao lưu gần nhất, danh sách tài khoản và dung lượng, mã mời và thống kê yêu cầu. Bạn cũng có thể tạo mã mời, đổi quota, gỡ liên kết chia sẻ và xóa tài khoản ngay trên đó. Trang không bao giờ hiển thị nội dung ghi chú vì máy chủ không thể đọc được.

Trang này mặc định **tắt hoàn toàn** (trả về 404 như mọi đường dẫn không tồn tại) cho đến khi bạn tạo mật khẩu:

```sh
freeink-cloud admin       # bật trang /admin và in mật khẩu mới (chỉ hiện đúng một lần)
freeink-cloud admin off   # tắt trang /admin
```

Sau khi bật, truy cập `https://<tên-miền-của-bạn>/admin` mà không cần khởi động lại máy chủ.

**Ai giữ mật khẩu này đều có thể xóa toàn bộ tài khoản.** Hãy lưu nó vào trình quản lý mật khẩu và chỉ mở `/admin` qua HTTPS. Nếu làm mất hoặc nghi ngờ bị lộ, chạy lại `freeink-cloud admin` — mật khẩu cũ sẽ mất hiệu lực ngay lập tức. Mật khẩu này không nằm trong bản sao lưu, nên khi khôi phục máy chủ thì `/admin` luôn ở trạng thái tắt.

Nếu muốn thêm một lớp bảo vệ, bạn có thể đặt xác thực ở reverse proxy cho đường dẫn `/admin` (ví dụ Cloudflare Access) hoặc chặn hẳn truy cập từ internet vào đường dẫn đó.

### Bản web

[FreeInk trong trình duyệt](https://github.com/freeink-app/freeink-web) là phần tùy chọn và đang thử nghiệm. Caddy phục vụ bản này ở `https://<tên-miền>/app/` từ thư mục `web` cạnh `compose.yaml`. Khi thư mục đó trống, `/app/` trả về 404.

**Ai sửa được các tệp này thì có thể đặt một trang giả mạo để lấy mật khẩu hoặc khóa của người dùng trang đó, rồi từ đó mở ghi chú của họ.** Ghi chú trên máy chủ vẫn được mã hóa. Ứng dụng trên máy tính không có điểm yếu này. Nếu chuyện đó xảy ra, xem [Khi máy chủ bị xâm nhập](#khi-máy-chủ-bị-xâm-nhập). Chỉ dùng tệp nén có SHA-256 khớp với giá trị mà nhóm phát triển công bố, và chỉ dùng qua HTTPS.

Mỗi bản phát hành là một tệp nén gồm `index.html` và một thư mục đặt tên theo mã hash. Cài hoặc nâng cấp không cần khởi động lại; chép thư mục trước để không ai nhận trang thiếu tệp:

```sh
cd /opt/freeink-cloud
sha256sum freeink-web-<id>.tar.gz
tar -xzf freeink-web-<id>.tar.gz -C web --exclude index.html
tar -xzOf freeink-web-<id>.tar.gz index.html > web/.next && mv web/.next web/index.html
```

- **Để quay lại bản cũ**, chạy lại dòng cuối với tệp nén trước đó. Giữ thư mục của bản trước trong `web` vì các tab đang mở vẫn cần. Vài ngày sau có thể xóa những thư mục cũ hơn.
- **Để tắt**, xóa `web/index.html`. Khi đó liên kết chia sẻ lại hiện trang `/s`. Các tab đang mở vẫn chạy cho đến khi đóng.
- Nếu dùng reverse proxy riêng, hãy chép các phần `/app` và `/s` trong [Caddyfile](../Caddyfile), hoặc dùng [apache.conf](https://github.com/freeink-app/freeink-web/blob/main/docs/apache.conf). `/app/` và `/v1` phải cùng một địa chỉ, và không thứ gì ở giữa được sửa hay chèn script vào các trang này, hoặc lưu cache nhiều hơn mức `Cache-Control` cho phép: chỉ các tệp trong thư mục đặt tên theo mã hash, vì chúng không bao giờ đổi.

## Cấu hình

Mọi thiết lập đều dùng biến môi trường. Xem mẫu tại [.env.example](../.env.example).

| Biến | Mặc định | Ý nghĩa |
|---|---|---|
| `FREEINK_DATA` | `data` | Thư mục chứa dữ liệu |
| `FREEINK_BIND` | `127.0.0.1:8080` | Địa chỉ lắng nghe |
| `FREEINK_REGISTRATION` | `invite` | `invite`, `open` hoặc `closed` |
| `FREEINK_QUOTA_MB` | 2048 | Dung lượng tối đa mỗi tài khoản (gồm cả lịch sử) |
| `FREEINK_LINKS` | `on` | Đặt `off` để tắt liên kết chia sẻ |
| `FREEINK_BEHIND_PROXY` | 0 | Đặt `1` nếu chạy sau reverse proxy cung cấp IP người dùng |
| `FREEINK_KEEP_ALL_HOURS` | 24 | Thời gian giữ 1 bản mỗi 5 phút (trong giờ đầu giữ mọi bản bị thay thế; trước 0.3.0 giữ toàn bộ trong suốt khoảng này) |
| `FREEINK_KEEP_HOURLY_DAYS` | 7 | Thời gian giữ 1 bản mỗi giờ |
| `FREEINK_KEEP_DAILY_DAYS` | 90 | Thời gian giữ 1 bản mỗi ngày |
| `FREEINK_KEEP_LARGE_DAYS` | 14 | Thời gian giữ 1 bản mỗi ngày cho phiên bản Word tốn thêm hơn 1 MB (không có mức giữ theo giờ; ảnh dùng chung không tính vào mức này) |
| `FREEINK_KEEP_DELETED_DAYS` | 30 | Thời gian có thể khôi phục ghi chú đã xóa |
| `FREEINK_BACKUP_TO` | không đặt | Nơi lưu bản sao lưu: thư mục cục bộ hoặc `s3://bucket/folder` |
| `FREEINK_BACKUP_HOURS` | 24 | Chu kỳ tự động sao lưu (giờ) |
| `FREEINK_BACKUP_KEEP_DAYS` | 35 | Thời gian giữ bản sao lưu và dữ liệu liên quan (tối thiểu 2 ngày) |
| `FREEINK_OBJECTS` | trong `FREEINK_DATA` | Tùy chọn lưu các tệp mã hóa ở thư mục khác hoặc `s3://bucket/folder` |
| `FREEINK_METRICS_BIND` | tắt | Địa chỉ cho Prometheus, ví dụ `127.0.0.1:9090` |
| `FREEINK_LOG` | `info` | Mức log: `error`, `warn`, `info` hoặc `debug` |

Các đường dẫn S3 cần `AWS_ENDPOINT_URL`, `AWS_ACCESS_KEY_ID` và `AWS_SECRET_ACCESS_KEY` (một số nhà cung cấp cần thêm `AWS_REGION`). Thêm tiền tố `BACKUP_` vào trước tên biến nếu chỉ muốn áp dụng cho sao lưu.

## Sao lưu

Đám mây **không thay thế bản sao lưu**: xóa ghi chú trên một thiết bị sẽ xóa ở mọi nơi. Hãy thiết lập `FREEINK_BACKUP_TO` hoặc chạy lệnh sao lưu theo lịch riêng:

```sh
freeink-cloud backup /mnt/other-disk/freeink
freeink-cloud backup s3://bucket/freeink
```

- Nơi sao lưu phải nằm trên ổ cứng khác, tốt nhất là ở nơi khác. Volume `backup` trong `compose.yaml` nằm trên cùng ổ đĩa — hãy đổi sang ổ cứng khác đã mount hoặc dùng S3.
- Mỗi lần sao lưu lưu một bản database và mỗi tệp mã hóa một lần duy nhất. Lần đầu sẽ lâu; các lần sau chỉ chép những gì mới.
- Giữ toàn bộ bản sao của 2 ngày gần nhất, và 1 bản mỗi ngày trước đó trong tối đa 35 ngày.
- Mọi nội dung trong bản sao lưu đều đã mã hóa, trừ tên đăng nhập, tên thiết bị, dung lượng và thời gian. Bản sao lưu không chứa phiên đăng nhập nên không dùng để mở tài khoản được.
- Nếu nhà cung cấp hỗ trợ, hãy cấp cho bản sao lưu một khóa không có quyền xóa. Máy chủ sẽ ghi log báo không xóa được bản cũ nhưng không ảnh hưởng gì. Khi dọn file cũ bằng quy tắc của bucket, **tuyệt đối không xóa file trong `objects/`** vì bản sao mới nhất có thể vẫn cần tệp cũ.
- Bản sao lưu giữ 1 phiên bản mỗi 5 phút của một trang, thay vì mọi nét thay đổi trong giờ cuối.
- **Một nơi sao lưu chỉ dùng cho một máy chủ.** Máy chủ sẽ từ chối ghi vào bản sao lưu của máy chủ khác (ví dụ máy chủ cũ mà nó thay thế). Hãy khôi phục bản đó trước. Nếu không xác minh được chủ sở hữu của bản sao bất ngờ, máy chủ sẽ dừng sao lưu — hãy kiểm tra ổ đĩa hoặc bucket trước khi thử lại.
- Nếu sao lưu lỗi, máy chủ tự thử lại sau 1 giờ. Nếu một vài tệp trên máy chủ bị thiếu hoặc hỏng, bản sao lưu vẫn chép phần còn lại và báo là chưa đầy đủ.

**Tự sao lưu tại nhà** không cần thuê dịch vụ ngoài: bạn có thể dùng một máy nhỏ chạy phần mềm chia sẻ thư mục qua giao thức S3 như [versitygw](https://github.com/versity/versitygw).

- Chỉ cho phép truy cập qua mạng riêng như Tailscale hoặc WireGuard. Nếu máy chủ chính hỏng, máy mới cần tham gia mạng này trước khi khôi phục.
- **Khóa gốc của gateway S3 tự dựng có quyền xóa sạch mọi thứ**, và ai chiếm được máy chủ chính sẽ có khóa đó. Hãy giữ thêm bản sao mà khóa này không chạm tới được (snapshot máy ảo hoặc chép hàng ngày sang thư mục khác) và thỉnh thoảng kiểm tra xem nó vẫn chạy.
- Khởi động `versitygw` kèm cờ `--keep-alive` để không phải mở kết nối mới cho từng tệp (giảm một nửa thời gian sao lưu qua mạng).
- `versitygw` lưu file thường trên ổ cứng, nên bạn có thể khôi phục trực tiếp mà không cần S3 server hay khóa: gắn thư mục chứa `db` và `objects` bằng `-v <folder>:/backup:ro` rồi chạy `restore /backup`.
- Khi máy ở nhà tắt, FreeInk Cloud vẫn chạy bình thường và ghi log báo lỗi mỗi giờ. `/health/backup` sẽ trả về `503` sau 2 ngày. Khi máy bật lại, sao lưu sẽ tự động tiếp tục.

Mỗi tuần một lần, máy chủ tự kiểm tra mọi tệp trong thư mục dữ liệu và tải lại tệp bị thiếu/hỏng từ bản sao lưu. Lệnh `freeink-cloud check` thực hiện kiểm tra này ngay lập tức. Mỗi ngày một lần, máy chủ kiểm tra xem có tệp nào bị thiếu trên bản sao lưu không để gửi lại. Lệnh `freeink-cloud check <place>` đọc và kiểm tra toàn bộ bản sao lưu (kể cả database). Dù vậy, hãy thỉnh thoảng thử khôi phục thật: bản sao lưu chưa từng khôi phục thử thì chưa thể yên tâm.

## Khôi phục

Khôi phục cần một thư mục dữ liệu trống. Đừng ghi đè lên thư mục cũ trước khi chắc chắn mọi thứ đã ổn.

```sh
# Không dùng Docker: tắt máy chủ trước.
FREEINK_DATA=/var/lib/freeink-new freeink-cloud restore /mnt/other-disk/freeink
FREEINK_DATA=/var/lib/freeink-new freeink-cloud serve

# Với Docker:
docker compose stop server
docker compose run --rm -e FREEINK_DATA=/data/new server restore /backup
echo FREEINK_DATA=/data/new >> .env
docker compose --profile tls up -d
```

Mặc định lệnh sẽ khôi phục bản mới nhất. Dùng `restore <place> db/<time>.db` nếu muốn lấy bản cũ hơn. Nếu quá trình bị gián đoạn, chỉ cần chạy lại với cùng đích đến — các tệp đã tải sẽ được kiểm tra trước khi dùng lại (với S3 sẽ đọc toàn bộ tệp).

Sau khi khôi phục, mọi thiết bị cần đăng nhập lại và mọi liên kết chia sẻ đều mất. Chúng sẽ tự nhận ra máy chủ vừa được khôi phục từ bản sao lưu và gửi lại những gì còn thiếu trên máy chủ. Chỉ những ghi chú không còn trên bất kỳ thiết bị nào mới có thể mất. Nếu bản sao lưu thiếu tệp, lệnh sẽ báo số lượng và khôi phục toàn bộ phần còn lại.

**Tuyệt đối không bật lại máy chủ trực tiếp trên thư mục dữ liệu cũ** (như snapshot ổ cứng). Thiết bị sẽ không biết dữ liệu đã bị quay ngược và có thể hiểu nhầm trang cũ là trang mới. Nếu không còn cách nào khác ngoài snapshot, hãy tắt máy chủ và chạy `freeink-cloud repair` trước khi bật lại. Lệnh `repair` cũng dùng khi có tệp bị mất mà bản sao lưu không có — thiết bị sẽ so sánh lại toàn bộ và gửi lên phần còn lưu.

Nếu có tệp không thể phục hồi, `repair` sẽ gỡ các phiên bản cần tệp đó. Nếu lỗi đọc xảy ra hoặc bản sao lưu chưa có database, `repair` sẽ dừng lại trước khi xóa gì và nêu rõ tên file lỗi. Hãy kiểm tra ổ đĩa đã gắn hoặc bucket còn truy cập được rồi thử lại; nếu chỉ riêng file đó bị hỏng thì dời nó sang chỗ khác trước.

## Di chuyển

**Chuyển tài khoản sang máy chủ khác.** Ghi chú luôn có sẵn trên thiết bị, nên chỉ cần chuyển từ đó:

1. Cập nhật FreeInk trên mọi thiết bị, mở ứng dụng và chờ đến khi báo "All notes are in the cloud" (Tất cả ghi chú đã lên đám mây). Thiết bị nào bị bỏ sót có thể gửi lại những mục đã xóa trước đó.
2. Trên thiết bị đầu tiên, tắt đám mây rồi tạo tài khoản trên máy chủ mới. Toàn bộ ghi chú, tệp và hình ảnh sẽ được tải lên đó.
3. Trên các thiết bị còn lại, tắt đám mây rồi đăng nhập vào tài khoản mới. Ghi chú trùng nhau sẽ không bị nhân đôi.
4. Khi đã đủ mọi thứ trên máy chủ mới, xóa tài khoản trên máy chủ cũ.

Lịch sử phiên bản cũ và ghi chú đã xóa sẽ không được chuyển sang. Bộ mô phỏng kiểm thử đã kiểm chứng quy trình này trên 3 thiết bị và đối chiếu từng ghi chú.

**Chuyển toàn bộ máy chủ sang máy khác.** Tắt máy chủ, sao chép thư mục dữ liệu (volume `data`) và file `.env` sang máy mới, khởi động lại rồi đổi địa chỉ DNS. Không ai phải đăng nhập lại. **Tuyệt đối không bật máy chủ cũ sau đó.** Hoặc bạn có thể khôi phục từ bản sao lưu trên máy mới (khi đó mọi người sẽ phải đăng nhập lại).

## Nâng cấp

```sh
docker compose exec server freeink-cloud backup
git fetch --tags && git checkout v<số-phiên-bản>
docker compose --profile tls up -d --wait --force-recreate
```

Thiếu `--force-recreate`, Caddy vẫn chạy với `Caddyfile` cũ. Khi bạn tự sửa file này cũng vậy.

**Nhận thông báo phiên bản mới:** trên [GitHub](https://github.com/freeink-app/freeink-cloud), chọn *Watch → Custom → Releases* để nhận email. Nếu có bản vá bảo mật, hãy cập nhật sớm.

Nếu bản mới cần nâng cấp cấu trúc database, máy chủ sẽ tự lưu bản sao `before-migration-<number>.db` trong thư mục dữ liệu trước. Các phiên bản FreeInk cũ vẫn tương thích với máy chủ mới ít nhất 12 tháng.

Cách quay lại bản cũ: tắt máy chủ, dời `freeink-cloud.db`, `freeink-cloud.db-wal` và `freeink-cloud.db-shm` sang chỗ khác, đổi tên bản sao thành `freeink-cloud.db`, chạy `git checkout v<số-phiên-bản-cũ>` rồi chạy lại lệnh `docker compose`. Thiết bị sẽ tự gửi lại những thay đổi phát sinh sau bản sao đó. Những gì chỉ máy chủ có sẽ mất: phiên bản cũ trong khoảng thời gian đó, phiên đăng nhập của thiết bị mới và mọi liên kết chia sẻ.

## Khi máy chủ bị xâm nhập

Phần này dành cho trường hợp người khác đã sửa được máy chủ, và cả khi bị mất tài khoản Cloudflare hoặc DNS, vì ai giữ tài khoản đó cũng đưa được trang giả lên địa chỉ của bạn. Nếu không chắc, hãy xử lý như đã bị xâm nhập.

**Ghi chú bị lộ là do lộ mật khẩu, không phải do máy chủ.** Vào được máy chủ cũng không đọc được ghi chú, vì chúng đã được mã hóa. Máy chủ không bao giờ nhận được mật khẩu, và chỉ giữ khóa ở dạng đã bị khóa lại bằng mật khẩu đó. Người chép hết dữ liệu chỉ có ghi chú đã mã hóa và những gì [chính bạn thấy được](#dữ-liệu-bạn-có-thể-thấy-và-cần-bảo-vệ). Khi đó chỉ mật khẩu yếu mới gặp nguy hiểm, vì họ có thể thử đoán trên bản sao đó.

**Mật khẩu có thể bị lộ qua trang giả mạo.** Người kiểm soát được máy chủ hoặc địa chỉ của nó có thể thay [bản web](#bản-web) bằng một trang đánh cắp. Khi đó chỉ những ai dùng trang giả mới bị ảnh hưởng: trang lấy mật khẩu họ gõ vào, hoặc lấy khóa nếu họ đã đăng nhập sẵn, rồi từ đó mới đọc được ghi chú. Ghi chú chia sẻ được mở trên trang giả cũng vậy. Người chỉ dùng ứng dụng trên máy tính không bao giờ tải trang đó.

**1. Tắt máy chủ** bằng `docker compose --profile tls down`. Chỉ xóa bản web là không đủ, vì họ có thể đặt lại. FreeInk vẫn chạy bình thường trên mọi thiết bị. Nếu chỉ mất tài khoản Cloudflare hoặc DNS, hãy lấy lại tài khoản trước, và tắt mọi thứ dẫn đến địa chỉ của bạn cho đến lúc đó.

**2. Dựng lại trên một máy sạch.** Đừng dọn dẹp máy cũ để dùng tiếp, hãy tắt và giữ lại.

- Dùng khóa SSH mới và khóa mới cho nơi lưu bản sao lưu. Đổi mật khẩu tài khoản thuê máy chủ, DNS và Cloudflare, rồi bật xác thực hai bước.
- [Khôi phục](#khôi-phục) một bản sao lưu từ trước khi bị xâm nhập. Việc này kết thúc mọi phiên đăng nhập, liên kết chia sẻ và mã mời, đồng thời tắt `/admin`. Các thiết bị sẽ gửi lại phần còn thiếu.
- Tải lại bản web và so SHA-256, hoặc không cài bản web nữa.

**3. Báo cho người dùng ngay,** đừng đợi đến khi máy chủ chạy lại: chuyện gì đã xảy ra, từ lúc nào, và họ phải làm gì. Log không cho biết ai đã dùng bản web, nên hãy báo cho tất cả. Tùy nơi bạn sống, pháp luật cũng có thể yêu cầu bạn trình báo.

- **Người chỉ dùng ứng dụng trên máy tính và có mật khẩu mạnh** chỉ cần đăng nhập lại.
- **Người đã dùng bản web trong thời gian trang có thể bị giả mạo, hoặc có mật khẩu yếu, cần tài khoản mới.** Chỉ đổi mật khẩu là không đủ: khóa của ghi chú giữ nguyên suốt đời một tài khoản. Hãy gửi mã mời cho họ. Họ mở ứng dụng trên máy tính, chờ đến khi mọi ghi chú đã có trên máy đó, rồi làm theo phần [Chuyển tài khoản](#di-chuyển) với mật khẩu mới, vẫn trên máy chủ này. Họ cũng cần đổi mật khẩu cũ ở mọi nơi khác đang dùng nó.
- **Những gì đã bị đọc thì không lấy lại được.** Ai lưu mật khẩu hay bí mật khác trong ghi chú thì nên đổi cả những thứ đó.

## Theo dõi và cảnh báo

- `/health/live` trả về OK khi chương trình đang chạy. `/health/ready` kiểm tra database và ổ đĩa (cần trống tối thiểu 512 MB). Dưới 512 MB, máy chủ từ chối tải tệp mới; dưới 256 MB, từ chối mọi thay đổi trừ thao tác xóa để tránh đầy database.
- `/health/backup` trả về `200` nếu bản sao lưu đầy đủ gần nhất chưa quá 2 ngày, và `503` nếu quá hạn (hoặc nếu có tệp bị mất mà bản sao lưu không có — chạy `check` để xem và `repair` để xử lý).
- **Hãy đặt cảnh báo từ bên ngoài** bằng dịch vụ giám sát uptime bất kỳ cho `/health/ready` (sập máy chủ hoặc sắp đầy đĩa) và `/health/backup`. Hai địa chỉ này công khai và không tiết lộ thông tin khác.
- `/metrics` cung cấp số liệu cho Prometheus: số lượng và thời gian yêu cầu theo route, số tài khoản, dung lượng dùng, chỗ trống và `freeink_last_backup_seconds`.
- Log xuất dạng JSON ra stderr (Docker giữ tối đa 50 MB), gồm route, mã trạng thái và thời gian xử lý — không có tên người dùng, địa chỉ IP hay nội dung ghi chú. Yêu cầu bị giới hạn tốc độ chỉ ghi trong `/metrics`. Nếu đồng hồ hệ thống nhảy quá một tháng, máy chủ sẽ cảnh báo trong log và tạm ngừng dọn dữ liệu cũ trong 1 ngày cho đến khi bạn chỉnh lại giờ. Người dùng có thể gửi bạn giá trị `x-request-id` của yêu cầu bị lỗi để tra cứu. `Caddyfile` cũng tắt log lỗi vì log lỗi mặc định của Caddy chứa địa chỉ IP người dùng.

## Dữ liệu bạn có thể thấy và cần bảo vệ

Quản trị viên có thể thấy tên đăng nhập, tên thiết bị, số lượng ghi chú và trang, dung lượng, thời điểm thay đổi và ghi chú nào đang được chia sẻ bằng liên kết. Bạn không thể thấy tiêu đề, văn bản, nét viết hay tệp đính kèm. Người chiếm được ổ đĩa cũng chỉ thấy các siêu dữ liệu này, nhưng tùy quy định pháp luật nơi bạn sống, chúng vẫn có thể được coi là dữ liệu cá nhân.

Mỗi thư mục dữ liệu chỉ chạy được một tiến trình máy chủ tại một thời điểm (tiến trình thứ hai sẽ từ chối khởi động). Không hỗ trợ chạy nhiều instance cùng dùng một thư mục. Xem số liệu đo đạc tại [DESIGN.md](DESIGN.md) — một máy chủ đủ phục vụ hàng nghìn người dùng.
