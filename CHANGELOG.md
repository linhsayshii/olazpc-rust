# Thay đổi theo phiên bản

Các bản trước beta 13: xem [Releases](https://github.com/linhsayshii/olazpc-rust/releases).

## 0.1.0-beta.13

Gọi điện, đồng bộ từ điện thoại, nhắc hẹn 1-1 và agent AI đã được thử với tài khoản thật. Phần lớn các mục còn lại mới qua kiểm thử tự động.

**Mới**

- Bản cho Linux: gói `.deb` (Ubuntu, Debian) và gói Arch.
- Gọi thoại và video, 1-1 và nhóm, chạy ngay trong Olaz. Chọn được micro, loa và camera trong lúc gọi. Có chuông và tiếng báo kết thúc.
- Agent AI (Claude, Codex, Antigravity, Hermes Agent…) đọc và nhắn tin trong những cuộc trò chuyện bạn chọn, tắt sẵn ([hướng dẫn](docs/agent-mcp.md)).
- Tìm tin nhắn trên mọi cuộc trò chuyện, gõ không dấu cũng được.
- Khóa màn hình bằng mã 4 số (`⌘L`). "Đăng xuất" không còn phím tắt `⇧⌘L`.
- Gửi thư mục không cần tự nén, xem trước ảnh đang chờ gửi, thẻ xem trước link, thẻ ngân hàng kèm mã QR.
- Bấm link nhóm thì tham gia ngay trong Olaz. Xóa bạn.
- Đồng bộ từ điện thoại không cần cài thêm zstd, và báo lỗi khi mất một phần dữ liệu.
- Tự nối lại sau khi máy ngủ, đổi mạng hoặc mất kết nối ngầm.

**Sửa lỗi**

- Xóa tin và xóa hội thoại không đồng bộ sang điện thoại; tin đã thu hồi hiện lại nội dung.
- Gửi trùng tin khi mạng chậm; cuộn lên không tải tin cũ; ảnh kẹt ở "Không tải được ảnh".
- GIF trong trò chuyện mã hóa gửi không mã hóa; tin mã hóa đang đọc được bị khóa lại sau khi mở app.
- Ảnh, tệp, sticker và GIF không mang thời gian tự xóa; trả lời ảnh hoặc tệp bị mất ảnh thu nhỏ.
- Không tạo được nhắc hẹn 1-1; "Báo xấu" và đánh dấu chưa đọc gọi sai cách.
- Nhóm mất tên hoặc hiện lại dòng không tên sau khi rời; link mời mới không hiện trong đoạn chat.
- Nhắn trước cho người lạ thì đoạn chat mang tên của chính mình; ảnh đồng bộ từ Android hiện đường dẫn `content://…`.
- Bản sao lưu cho điện thoại chỉ có 500 tin mới nhất mỗi cuộc trò chuyện. **Bản sao lưu tạo trước beta 13 bị thiếu tin, bạn cần tạo lại.**

**Đã bỏ**: menu "Nhà phát triển".
