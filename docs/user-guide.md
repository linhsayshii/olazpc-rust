# Hướng dẫn sử dụng Olaz

Dành cho Olaz 0.1.0-beta.13 trên macOS và Linux. Olaz là ứng dụng Zalo không chính thức, bạn dùng với tài khoản của mình và tự chịu rủi ro. Phím tắt trong bài là của Mac, bảng [Phím tắt](#phím-tắt) có phím của Linux.

- [Cài đặt](#cài-đặt)
- [Đăng nhập và lấy tin nhắn cũ](#đăng-nhập-và-lấy-tin-nhắn-cũ)
- [Nhắn tin](#nhắn-tin)
- [Tìm kiếm và sắp xếp](#tìm-kiếm-và-sắp-xếp)
- [Gọi điện](#gọi-điện)
- [Nhóm và cộng đồng](#nhóm-và-cộng-đồng)
- [Riêng tư](#riêng-tư)
- [Dữ liệu và sao lưu](#dữ-liệu-và-sao-lưu)
- [Agent AI](#agent-ai)
- [Phím tắt](#phím-tắt)
- [Khi gặp lỗi](#khi-gặp-lỗi)

## Cài đặt

Tải ở trang [Releases](https://github.com/linhsayshii/olazpc-rust/releases). Khi có bản mới, tải về và cài đè; tin nhắn và đăng nhập được giữ nguyên.

**macOS 26 trở lên** (Apple Silicon và Intel)

1. Mở `Olaz-0.1.0-beta.13.dmg`, kéo Olaz vào Applications.
2. Bản này chưa được Apple xác nhận (notarize) nên macOS chặn lần mở đầu. Chạy lệnh sau trong Terminal, hoặc mở Olaz một lần rồi vào System Settings ▸ Privacy & Security ▸ Open Anyway. Mỗi bản tải mới cần làm lại bước này.

   ```bash
   xattr -dr com.apple.quarantine /Applications/Olaz.app
   ```

**Linux**

Thêm kho của Olaz một lần, sau đó Olaz có bản mới cùng lúc với cả máy (`sudo apt update && sudo apt upgrade`, hoặc `sudo pacman -Syu`).

```bash
# Ubuntu 24.04 trở lên, Debian có GTK 4.14, máy x86-64 và ARM
sudo wget -O /etc/apt/sources.list.d/olaz.sources https://linhsayshii.github.io/olazpc-rust/olaz.sources
sudo apt update && sudo apt install olaz

# Arch Linux
curl -fsS https://linhsayshii.github.io/olazpc-rust/olaz.asc | sudo pacman-key --add -
sudo pacman-key --lsign-key 27EF556EFDB15367F2A8337456EF5F8555CD74D0
printf '\n[olaz]\nServer = https://linhsayshii.github.io/olazpc-rust/arch\n' | sudo tee -a /etc/pacman.conf
sudo pacman -Syu olaz
```

Đã cài bằng tệp tải về thì chạy các lệnh trên là chuyển sang dùng kho, dữ liệu và đăng nhập vẫn giữ nguyên. Không muốn thêm kho thì tải tệp `.deb` hoặc `.pkg.tar.zst` ở trang [Releases](https://github.com/linhsayshii/olazpc-rust/releases).

Trên Hyprland và các môi trường không phải GNOME hay KDE, cài thêm `xdg-desktop-portal-gtk` để chọn tệp và `mako` để có thông báo. Fedora cần tự build, xem [linux/README.md](../linux/README.md).

## Đăng nhập và lấy tin nhắn cũ

1. Mở Zalo trên điện thoại, chạm biểu tượng quét mã QR, quét mã trên màn hình Olaz rồi chọn **Đăng nhập**.
2. Chọn **Đồng bộ ngay** để lấy tin nhắn cũ, rồi chọn **Đồng ý** trên điện thoại. Giữ Zalo trên điện thoại mở cho đến khi xong, thường mất vài phút.

Bạn có thể đồng bộ sau ở **Cài đặt ▸ Tài khoản ▸ Đồng bộ ngay**. Trên Mac, lần mở đầu Olaz còn tải ngầm khoảng 340 MB từ máy chủ của VNG cho trình gọi dự phòng và việc sao lưu.

Zalo chỉ cho mỗi tài khoản một phiên trên máy tính. Đăng nhập Olaz sẽ đăng xuất Zalo PC và Olaz ở máy khác.

## Nhắn tin

- **Gửi:** Return để gửi, ⇧Return để xuống dòng. Gõ `@` để nhắc tên, `/` để chọn tin nhắn nhanh (tạo ở Cài đặt ▸ Quyền riêng tư).
- **Ảnh, video, tệp, thư mục:** kéo thả, dán, hoặc bấm **+**. Mỗi tệp tối đa 1 GB. Thư mục được tự nén khi gửi.
- **Nút +** còn có nhắc hẹn, bình chọn (trong nhóm), danh thiếp và số tài khoản ngân hàng.
- **Với một tin nhắn:** rê chuột lên để thả cảm xúc hoặc trả lời. Bấm chuột phải để chia sẻ, ghim, thu hồi (trong 24 giờ), xóa chỉ ở phía bạn hoặc chọn nhiều tin.
- **Tin nhắn tự xóa:** đặt thời gian trong bảng thông tin của cuộc trò chuyện.
- **Gửi tin đồng thời:** gửi một tin cho tối đa 10 người, bằng nút hình máy bay giấy ở đầu danh sách trò chuyện.

Tin có hình ổ khóa được mã hóa đầu cuối. Trong Olaz, chỉ trò chuyện 1-1 có mã hóa này, nhóm thì không.

## Tìm kiếm và sắp xếp

- **⌘K** mở nhanh một người, một nhóm hoặc một lệnh.
- **Ô tìm kiếm** ở đầu danh sách tìm cả tin nhắn trong mọi cuộc trò chuyện. **⌘F** tìm trong cuộc trò chuyện đang mở. Gõ không dấu cũng được, nhưng phải từ đầu của chữ.
- **Thanh bên** chia trò chuyện thành Tin nhắn, Khác, Chưa đọc, Người lạ và Nhắc bạn. Thẻ phân loại dùng chung với Zalo.
- **Bấm chuột phải vào một cuộc trò chuyện** để ghim, tắt thông báo, đánh dấu chưa đọc, chuyển sang Khác, ẩn hoặc xóa.

## Gọi điện

Bấm nút gọi thoại hoặc gọi video ở đầu cuộc trò chuyện, cả 1-1 và nhóm (thêm tối đa 10 người). Mũi tên cạnh các nút trong cuộc gọi để đổi micro, loa và camera.

- Máy không có micro vẫn gọi và nghe được. Cắm micro khi đang gọi thì chọn nó bằng mũi tên cạnh nút micro.
- Cuộc gọi thoại không chuyển thành gọi video được, giống Zalo PC.
- Chưa vào được một cuộc gọi nhóm đang diễn ra, và chưa chia sẻ được màn hình.
- Trên Mac, nếu cuộc gọi hay lỗi, tắt **Cài đặt ▸ Chung ▸ Gọi điện bằng Olaz** để dùng trình gọi của Zalo.

## Nhóm và cộng đồng

Tạo nhóm bằng ⇧⌘N: nhóm tối đa 100 người, cộng đồng tối đa 1000 người. Quyền, duyệt thành viên, link mời, ghi chú và bình chọn nằm trong bảng thông tin của nhóm (⌥⌘I). Bấm link mời `zalo.me/g/…` thì Olaz hiện bảng tham gia ngay trong ứng dụng.

Khi bạn rời nhóm hoặc bị xóa khỏi nhóm, Olaz vẫn giữ tin nhắn cũ trên máy. Zalo PC thì xóa.

## Riêng tư

Các mục dưới đây nằm trong **Cài đặt ▸ Quyền riêng tư**.

- **Khóa màn hình:** đặt mã 4 số, khóa bằng ⌘L. Olaz hỏi mã mỗi lần mở. Mã chỉ che ứng dụng, không mã hóa dữ liệu trên máy, và Olaz không tự khóa khi bạn rời máy.
- **Ẩn trò chuyện:** cuộc trò chuyện ẩn chỉ mở được bằng mã PIN, gõ vào ô tìm kiếm hoặc mở mục **Trò chuyện ẩn**. Nếu quên và đặt lại mã PIN, mọi trò chuyện đang ẩn sẽ bị xóa.
- Ai được nhắn tin, gọi điện, tìm thấy bạn, và danh sách đã chặn.

## Dữ liệu và sao lưu

**Cài đặt ▸ Dữ liệu** có:

- **Xuất dữ liệu / Nhập dữ liệu:** chuyển lịch sử sang máy khác, với cùng tài khoản Zalo. Nhập chỉ thêm tin còn thiếu.
- **Sao lưu tin nhắn** (chữ) để khôi phục trên điện thoại trong 3 ngày.
- Xem và dọn dung lượng.

Dữ liệu nằm ở `~/Library/Application Support/Olaz` trên Mac và `~/.local/share/olaz` trên Linux.

## Agent AI

Claude, Codex, Antigravity, Hermes Agent và các agent dùng MCP có thể đọc và nhắn tin trong những cuộc trò chuyện bạn chọn. Tính năng này tắt sẵn. Đọc [hướng dẫn riêng](agent-mcp.md) trước khi bật, vì tin agent đọc sẽ được gửi tới dịch vụ AI của nó.

## Phím tắt

| Việc | macOS | Linux |
|---|---|---|
| Tìm nhanh người, nhóm | ⌘K | Ctrl+K |
| Tìm trong cuộc trò chuyện | ⌘F | Ctrl+F |
| Tìm trong mọi cuộc trò chuyện | ⌥⌘F | Ctrl+Shift+F |
| Tạo nhóm | ⇧⌘N | Ctrl+Shift+N |
| Trả lời tin cuối | ⌘R | Ctrl+R |
| Mở trò chuyện đã ghim thứ 1 đến 9 | ⌘1 đến ⌘9 | Ctrl+1 đến Ctrl+9 |
| Tin nhắn, Khác, Chưa đọc… | ⌥⌘1 đến ⌥⌘7 | Ctrl+Alt+1 đến Ctrl+Alt+7 |
| Ghim / đánh dấu chưa đọc | ⇧⌘P / ⇧⌘U | Ctrl+Shift+P / Ctrl+Shift+U |
| Bảng thông tin | ⌥⌘I | Ctrl+Alt+I |
| Khóa màn hình | ⌘L | Ctrl+L |
| Cài đặt | ⌘, | Ctrl+, |

Trên Linux, F1 hiện đủ danh sách phím tắt.

## Khi gặp lỗi

| Hiện tượng | Cách xử lý |
|---|---|
| Olaz tự đăng xuất | Tài khoản vừa đăng nhập ở Zalo PC hoặc máy khác. Đăng nhập lại ở máy bạn muốn dùng |
| Thiếu tin nhắn cũ, hoặc tin ghi "Đồng bộ từ điện thoại để xem" | Cài đặt ▸ Tài khoản ▸ Đồng bộ ngay |
| Người kia không nghe hoặc không thấy bạn | Cho Olaz dùng Microphone và Camera trong System Settings ▸ Privacy & Security, hoặc đổi thiết bị trong cuộc gọi |
| Linux: không thấy icon ở khay hệ thống | GNOME ngoài Ubuntu cần tiện ích "AppIndicator and KStatusNotifierItem Support"; Hyprland và sway cần thanh có khay, như Waybar |
| Không có thông báo | Xem Cài đặt ▸ Thông báo, và quyền thông báo của Olaz trong cài đặt hệ thống |
| Ảnh ghi "Không tải được ảnh" | Bấm **Thử lại**. Ảnh quá cũ có thể đã bị xóa trên máy chủ Zalo |

Nhật ký lỗi nằm ở `~/Library/Application Support/Olaz/logs/engine.log` trên Mac. Trên Linux, chạy `olaz` trong Terminal để xem. Olaz không ghi nội dung tin nhắn vào đó, nhưng bạn nên đọc lại trước khi gửi cho người khác.
