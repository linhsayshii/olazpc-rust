# Có gì mới trong Olaz

Mỗi bản phát hành có một mục ở đây, và trang [Releases](https://github.com/linhsayshii/olazpc-rust/releases) hiện đúng mục đó. Các bản trước beta 13 chỉ có ở trang Releases.

## 0.1.0-beta.14

### Icon ở khay hệ thống (Linux)

- Olaz có icon ở khay hệ thống. Bấm vào icon để mở hoặc đóng cửa sổ, bấm chuột phải để chọn **Mở Olaz** hoặc **Thoát**. Trên Ubuntu, bấm vào icon thì menu hiện ra.
- Icon có chấm đỏ khi còn cuộc trò chuyện chưa đọc. Cuộc trò chuyện ẩn hoặc đã tắt thông báo thì không tính.
- Môi trường không có khay thì Olaz chạy như trước. GNOME trên Arch Linux cần tiện ích **AppIndicator and KStatusNotifierItem Support**; Hyprland cần thanh có khay, như Waybar.

### Phím tắt

- **Đi tới cuộc trò chuyện** nay mở bằng `⌘T` (Linux: `Ctrl+T`), giống mở tab mới trong trình duyệt. Phím cũ `⌘K` / `Ctrl+K` không còn dùng.

### Sửa lỗi

- Mac: trong bảng **Đi tới cuộc trò chuyện**, chọn bằng phím mũi tên rồi nhấn Enter nay mở đúng dòng đang chọn. Trước đây có lúc Olaz mở dòng đầu, và vài dòng trên cùng không đổi màu khi được chọn.
- Linux chạy X11 (Xfce, phiên X11 của KDE…): khi đóng cửa sổ lúc đang mở một cuộc trò chuyện, tin mới của cuộc trò chuyện đó nay có thông báo và không bị đánh dấu là đã đọc.
### Sửa lỗi

- Mac: khi bạn đang ở ứng dụng khác, ở Space khác hoặc đã khóa màn hình, tin mới của cuộc trò chuyện đang mở nay có thông báo và không bị đánh dấu là đã xem. Tin chỉ được tính là đã xem khi bạn quay lại Olaz.
### Sửa lỗi

- Mac: khi vuốt ngang cuộc trò chuyện đang mở để ghim hoặc đánh dấu đã đọc, nền màu của dòng nay trượt theo nguyên vẹn. Trước đây nền co lại, chỉ còn một mẩu nhỏ.

## 0.1.0-beta.13

Olaz nay có bản cho Linux, gọi điện ngay trong ứng dụng, tìm được tin nhắn trên mọi cuộc trò chuyện và cho agent AI nhắn tin giúp bạn. Mục không ghi hệ máy là có trên cả Mac và Linux.

### Olaz cho Linux

Olaz lần đầu có trên Linux, với giao diện và các tính năng của bản Mac: trò chuyện, nhóm và cộng đồng, gọi điện, sticker, bình chọn, nhắc hẹn, trò chuyện ẩn, zCloud, đồng bộ từ điện thoại, sao lưu và khóa màn hình.

- Cài bằng `apt` trên Ubuntu 24.04 trở lên (máy x86-64 và ARM) hoặc `pacman` trên Arch Linux: thêm kho của Olaz một lần, bản mới về cùng các bản cập nhật của máy. Lệnh có trong [hướng dẫn](https://github.com/linhsayshii/olazpc-rust/blob/main/docs/user-guide.md#cài-đặt).
- Gõ tiếng Việt được với cả fcitx5 và ibus.
- Bật **Nền trong suốt** ở Cài đặt ▸ Giao diện để thấy hình nền máy phía sau cửa sổ. Chữ và ảnh vẫn rõ.

### Gọi thoại và video trong Olaz

- Gọi 1-1 hoặc gọi nhóm ngay trong Olaz. Cuộc gọi nhóm chia ô cho từng người, và bạn thêm được người khi đang gọi, tối đa 10 người khác.
- Đổi micro, loa và camera ngay trong cuộc gọi, bằng mũi tên cạnh các nút.
- Máy không có micro vẫn gọi và nghe được, cả gọi 1-1 và gọi nhóm. Cửa sổ cuộc gọi báo **Không có micro, bạn chỉ nghe được**. Nếu cắm micro khi đang gọi, chọn nó bằng mũi tên cạnh nút micro.
- Có chuông khi có người gọi đến và tiếng báo khi cuộc gọi kết thúc. Bạn nghe ở máy khác thì Olaz ngừng đổ chuông.
- Trên Mac, nếu cuộc gọi hay lỗi, tắt **Cài đặt ▸ Chung ▸ Gọi điện bằng Olaz** để dùng trình gọi của Zalo.

Olaz chưa vào được cuộc gọi nhóm đang diễn ra và chưa chia sẻ được màn hình. Cuộc gọi thoại không chuyển thành gọi video được, giống Zalo PC.

### Cho agent AI dùng Olaz

Claude, Codex, Antigravity, Hermes Agent và các agent dùng MCP đọc và nhắn tin được qua Olaz đang mở. Bạn có thể nhờ agent tóm tắt tin chưa đọc, tìm lại một tin, xem ảnh, trả lời, gửi ảnh và tệp, thả cảm xúc hoặc thu hồi tin.

- Bật ở **Cài đặt ▸ Agent**, rồi sao chép lệnh có sẵn cho agent bạn dùng. Tính năng này tắt sẵn.
- Agent chỉ thấy những cuộc trò chuyện bạn chọn. Trò chuyện ẩn không bao giờ lộ ra, và khi Olaz khóa màn hình thì agent không làm được gì.
- Nhờ agent gửi ảnh, video hoặc tệp ở bất kỳ đâu trên máy vào những cuộc trò chuyện bạn cho phép. Tệp ẩn và dữ liệu của Olaz thì không gửi được.
- Agent gửi tối đa 5 tin mỗi phút, tính cả tệp. Bạn đổi được sang 10, 20, 30 hoặc chỉ cho đọc.
- **Agent vừa làm** cho bạn xem lại 10 việc mới nhất, bấm **Xem tất cả** để xem đủ 50.

Olaz không hỏi lại trước khi agent gửi, và tin agent đọc được gửi tới dịch vụ AI của nó. Đọc [hướng dẫn](https://github.com/linhsayshii/olazpc-rust/blob/main/docs/agent-mcp.md) trước khi bật.

### Tìm tin nhắn ở mọi nơi

- Ô tìm kiếm ở đầu danh sách nay tìm cả tin nhắn trong mọi cuộc trò chuyện. Bấm vào kết quả để tới đúng tin đó.
- Gõ không dấu cũng ra, các từ theo thứ tự nào cũng được: "hop nhom" tìm thấy "Họp nhóm". Tìm trong một cuộc trò chuyện cũng vậy.
- Trò chuyện ẩn không hiện trong kết quả tìm chung.

### Khóa màn hình

- Đặt mã 4 số ở Cài đặt ▸ Quyền riêng tư, rồi bấm `⌘L` (Linux: `Ctrl+L`) khi rời máy. Olaz cũng hỏi mã mỗi lần mở.
- Khi đang khóa, thông báo không hiện tên người gửi và nội dung.
- Mã chỉ che ứng dụng, không mã hóa dữ liệu trên máy. Quên mã thì đăng xuất rồi đăng nhập lại.

### Gửi tin tiện hơn

- Gửi cả thư mục, không cần tự nén.
- Bấm vào ảnh đang chờ gửi để xem lại trước khi gửi.
- Dán link thì thấy ngay thẻ có tiêu đề, mô tả và ảnh.
- Gửi số tài khoản kèm tên ngân hàng thì có thẻ ngân hàng với mã QR để chuyển khoản, giống Zalo PC.

### Bạn bè và nhóm

- Xóa bạn từ menu cuộc trò chuyện, danh sách bạn bè hoặc bảng thông tin.
- Bấm link mời nhóm thì tham gia ngay trong Olaz, không mở trình duyệt.
- Khi bạn bị xóa khỏi nhóm hoặc rời nhóm từ máy khác, Olaz vẫn giữ tin nhắn cũ để bạn xem lại.

### Đồng bộ và kết nối ổn định hơn

- Đồng bộ tin nhắn từ điện thoại không cần cài thêm phần mềm nào. Nếu có phần tải lỗi, Olaz thử lại và báo cho bạn.
- Olaz tự nối lại sau khi máy ngủ hoặc đổi mạng.

### Đã sửa

- Tin, ảnh hoặc GIF bị gửi trùng khi mạng chậm.
- Xóa tin hoặc xóa hội thoại trong Olaz mà điện thoại vẫn còn. Tin đã thu hồi hiện lại nội dung.
- Cuộn lên đầu thì không tải thêm tin cũ.
- Ảnh kẹt ở "Không tải được ảnh" dù bấm "Thử lại".
- Không tạo được nhắc hẹn trong trò chuyện 1-1.
- Ảnh, tệp, sticker và GIF không tự xóa theo thời gian đã đặt.
- GIF trong trò chuyện mã hóa đầu cuối được gửi không mã hóa. Tin mã hóa đang đọc được bị khóa lại sau khi mở lại Olaz.
- Tin mới của cuộc trò chuyện đang mở không được báo khi Olaz nằm sau cửa sổ khác.
- Nhắn trước cho người chưa kết bạn thì cuộc trò chuyện mang tên của chính bạn. Rời nhóm xong hiện lại một dòng không tên.
- Đăng nhập tài khoản khác vẫn thấy nhóm và tin nhắn nhanh của tài khoản trước.
- Bản sao lưu cho điện thoại chỉ có 500 tin mới nhất của mỗi cuộc trò chuyện.

### Cần biết khi cập nhật

- **Bản sao lưu cho điện thoại tạo trước beta 13 bị thiếu tin, bạn cần tạo lại.**
- "Đăng xuất" không còn phím tắt `⇧⌘L`, và menu "Nhà phát triển" đã bỏ.
- Đây là bản beta. Gọi điện, đồng bộ từ điện thoại, nhắc hẹn 1-1 và agent AI đã được dùng thử với tài khoản thật; nhiều mục khác mới qua kiểm thử tự động.
