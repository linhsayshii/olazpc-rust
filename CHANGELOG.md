# Có gì mới trong Olaz

Mỗi bản phát hành có một mục ở đây, và trang [Releases](https://github.com/linhsayshii/olazpc-rust/releases) hiện đúng mục đó. Các bản trước beta 13 chỉ có ở trang Releases.

## 0.1.0-beta.14

Bản này chủ yếu làm Olaz chạy gọn hơn và sửa các lỗi gặp ở beta 13. Trên Linux, Olaz dùng ít RAM hơn nhiều và có icon ở khay hệ thống. Mục không ghi hệ máy là có trên cả Mac và Linux.

### Ít tốn RAM hơn (Linux)

- Cuộc trò chuyện nhiều ảnh không còn làm Olaz phình to. Trên máy ảo Ubuntu dùng để đo, mở một cuộc trò chuyện 60 ảnh tốn khoảng 200 MB, trước đây hơn 700 MB. Xem một ảnh cỡ đầy đủ cũng giảm từ hơn 900 MB xuống khoảng 200 MB.
- Đóng cửa sổ thì Olaz trả lại phần lớn bộ nhớ cho máy, và vẫn chạy nền để báo tin mới.
- Cuộn cuộc trò chuyện nhiều ảnh mượt hơn. Ảnh vẫn nét như cũ.

Con số trên máy bạn có thể khác, tùy card đồ họa.

### Icon ở khay hệ thống (Linux)

- Olaz có icon ở khay hệ thống. Bấm vào icon để mở hoặc đóng cửa sổ, bấm chuột phải để chọn **Mở Olaz** hoặc **Thoát**. Trên Ubuntu, bấm vào icon thì menu hiện ra.
- Icon có chấm đỏ khi còn cuộc trò chuyện chưa đọc. Cuộc trò chuyện ẩn hoặc đã tắt thông báo thì không tính.
- Môi trường không có khay thì Olaz chạy như trước. GNOME trên Arch Linux cần tiện ích **AppIndicator and KStatusNotifierItem Support**; Hyprland cần thanh có khay, như Waybar.

### Agent AI làm được nhiều hơn

- Nhờ agent tải tệp, ảnh, video hoặc tin thoại trong một tin nhắn về thư mục Tải về, rồi mở ra đọc giúp bạn. Tệp có sẵn không bị ghi đè. Agent để **Chỉ đọc** cũng tải được, vì tải về không gửi gì đi.
- Agent xem được ảnh gốc, để đọc chữ nhỏ trong ảnh chụp màn hình hay hóa đơn.
- Agent đang chờ tin mới không còn sót tin khi rớt mạng, khi Olaz mở lại hoặc khi vừa đồng bộ từ điện thoại.

Xem thêm trong [hướng dẫn cho agent](https://github.com/linhsayshii/olazpc-rust/blob/main/docs/agent-mcp.md).

### Phím tắt

- **Đi tới cuộc trò chuyện** nay mở bằng `⌘T` (Linux: `Ctrl+T`), giống mở tab mới trong trình duyệt. Phím cũ `⌘K` / `Ctrl+K` không còn dùng.
- Linux: bôi đen một đoạn trong tin nhắn rồi bấm `Ctrl+C` để sao chép đúng đoạn đó.

### Đã sửa

- Tin đã thu hồi hoặc đã xóa vẫn hiện nội dung ở danh sách trò chuyện. Dòng nào đang bị kẹt sẽ đúng lại khi cuộc trò chuyện đó có tin mới.
- Cuộc gọi nhóm có thể tự ngắt dù những người khác vẫn đang nói chuyện. Lỗi này được báo trên Linux; bản sửa có trên cả Mac nhưng chưa được thử lại bằng cuộc gọi thật.
- Mac: tin mới của cuộc trò chuyện đang mở bị đánh dấu đã xem và không có thông báo, dù bạn đang ở ứng dụng khác, ở Space khác hoặc đã khóa màn hình. Nay tin chỉ được tính là đã xem khi bạn quay lại Olaz.
- Mac: trong bảng **Đi tới cuộc trò chuyện**, chọn bằng phím mũi tên rồi nhấn Enter có lúc lại mở dòng đầu, và vài dòng trên cùng không đổi màu khi được chọn.
- Mac: nền màu của cuộc trò chuyện đang mở co lại thành một mẩu nhỏ khi vuốt ngang để ghim hoặc đánh dấu đã đọc.
- Linux chạy X11 (Xfce, phiên X11 của KDE…): đóng cửa sổ khi đang mở một cuộc trò chuyện thì tin mới của cuộc trò chuyện đó không có thông báo và bị đánh dấu đã đọc.
- Linux (Ubuntu 26.04, Arch): không đổi được ảnh đại diện bằng ảnh có nền trong suốt; gửi ảnh đó trong trò chuyện mã hóa thì thiếu ảnh thu nhỏ, và agent không xem được.

### Cần biết khi cập nhật

- Trên Mac, tin nhắn mã hóa đầu cuối nay chạy bằng phần lõi mới của Olaz thay cho thư viện của Zalo. Đã dùng thử nhiều ngày với tài khoản thật, tin gửi và nhận đều đọc được. Bạn không cần làm gì, tin cũ và đăng nhập được giữ nguyên.
- Agent đang chờ tin từ trước khi cập nhật có thể báo "Cursor không đúng…". Cho nó chờ lại từ đầu là được.
- Đây là bản beta. Phần tiết kiệm RAM, icon ở khay và các tính năng mới của agent chưa được thử với tài khoản thật.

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
