# Cho agent AI dùng Olaz (MCP)

Agent AI trên máy của bạn (Claude, Codex, Antigravity, Hermes Agent hoặc agent khác nói được MCP) có thể đọc và nhắn tin Zalo qua Olaz đang mở. Agent không đăng nhập riêng nên không làm bạn bị đăng xuất. Dùng được trên Mac và Linux. Tính năng này tắt sẵn.

## Bật lên

1. Mở Olaz và đăng nhập, rồi vào **Cài đặt ▸ Agent** và bật **Cho agent dùng Olaz**.
2. Ở **Cuộc trò chuyện agent được dùng**, bấm **Thêm** và chọn từng cuộc trò chuyện. Lúc đầu chưa có cuộc nào, agent chỉ thấy những cuộc bạn chọn.
3. Ở **Agent được gửi**, chọn số tin mỗi phút: 5 (sẵn), 10, 20, 30 hoặc **Chỉ đọc, không gửi**.
4. Nối agent theo mục dưới đây.

## Nối agent

Olaz phải đang mở. Trong **Cài đặt ▸ Agent ▸ Kết nối**, bấm **Sao chép** ở agent bạn dùng, dán vào Terminal và chạy một lần. Lệnh sao chép từ Olaz luôn có đúng đường dẫn của bản bạn đang mở.

| Agent | Lệnh trên Linux |
|---|---|
| Claude Code | `claude mcp add --scope user olaz -- olaz --mcp` |
| Codex | `codex mcp add olaz -- olaz --mcp` |
| Antigravity | `agy mcp add olaz -- olaz --mcp` |
| Hermes Agent | `hermes mcp add olaz --command olaz --args --mcp` |

Trên Mac, thay chữ `olaz` đứng ngay trước `--mcp` (với Hermes là chữ đứng sau `--command`) bằng `"/Applications/Olaz.app/Contents/MacOS/Olaz"`.

**Ứng dụng Claude** không dùng lệnh: mở Settings ▸ Developer ▸ Edit Config, dán đoạn JSON sao chép từ Olaz vào tệp, lưu, rồi thoát hẳn và mở lại Claude. Nếu tệp đã có nội dung thì đừng dán đè, chỉ thêm phần còn thiếu:

```json
{
  "mcpServers": {
    "olaz": { "command": "/Applications/Olaz.app/Contents/MacOS/Olaz", "args": ["--mcp"] }
  }
}
```

**Agent khác**: thêm một máy chủ MCP kiểu stdio với lệnh như trên và tham số `--mcp`.

Khi agent đã nối, tên của nó hiện ở dòng **Đang kết nối**. Bạn có thể thử bằng câu: "Liệt kê các cuộc trò chuyện Zalo của tôi".

## Agent làm được gì

| Công cụ | Việc |
|---|---|
| `list_chats` | Liệt kê các cuộc trò chuyện bạn đã chọn, có số tin chưa đọc |
| `read_messages` | Đọc tin nhắn, tối đa 100 tin mỗi lần, đọc lùi được về tin cũ. Người gửi không thấy "Đã xem" |
| `search_messages` | Tìm chữ trong một cuộc trò chuyện, 30 tin mỗi lần, tìm tiếp được về tin cũ |
| `view_photo` | Xem ảnh trong một tin nhắn. Thêm `original: true` để xem ảnh nguyên bản, khi cần đọc chữ nhỏ |
| `download_file` | Tải tệp, ảnh, video hoặc tin thoại về thư mục Tải về, trả lại đường dẫn cho agent mở |
| `wait_for_messages` | Chờ tin mới của người khác, tối đa 50 giây mỗi lần |
| `send_message` | Gửi tin chữ, trả lời được một tin cụ thể |
| `send_file` | Gửi một tệp, ảnh hoặc video trên máy. Ảnh và video hiện như khi bạn tự gửi |
| `react` | Thả 👍 ❤️ 😆 😮 😢 😡 |
| `recall_message` | Thu hồi tin của bạn, trong vòng 24 giờ |

`wait_for_messages` trả về một `cursor` đánh dấu chỗ đã nghe tới. Agent đưa lại đúng `cursor` đó thì nhận tiếp từ chỗ cũ, kể cả khi mạng rớt, Olaz vừa mở lại hay lịch sử vừa được đồng bộ. Tin bị giữ lại lúc mất mạng về muộn vẫn được báo, còn tin cũ do cuộn lên hay đồng bộ từ điện thoại thì không.

Ảnh gốc trên khoảng 750 KB không gửi thẳng cho agent được, vì ứng dụng Claude giới hạn 1 MB mỗi câu trả lời. Khi đó `view_photo` báo agent dùng `download_file`. Ảnh JPEG XL được đổi sang JPEG cùng cỡ khi tải về, vì agent không mở được định dạng này. Tải lại một tệp đã tải thì agent nhận đường dẫn cũ, không có thêm bản sao.

Agent chỉ đọc được tin Olaz đã lưu trên máy này. Agent chưa gửi được sticker hay cả thư mục, chưa tạo hay quản lý nhóm, và chưa tìm được trên mọi cuộc trò chuyện cùng lúc.

## Giới hạn và an toàn

- **Olaz không hỏi lại trước khi gửi.** Số tin mỗi phút tính chung tin nhắn, tệp và cảm xúc của mọi agent. Thu hồi không tính, nhưng cũng bị chặn khi để **Chỉ đọc**.
- **Nội dung agent đọc được gửi tới dịch vụ AI của agent đó**, kể cả tin mã hóa đầu cuối và ảnh.
- **Người nhắn cho bạn có thể viết tin để lừa agent** làm theo ý họ. Việc chọn ít cuộc trò chuyện và đặt giới hạn thấp chỉ giảm thiệt hại, không ngăn được hẳn.
- **Agent gửi được mọi tệp trên máy mà bạn đọc được**, vào những cuộc trò chuyện bạn đã chọn. Chỉ có tệp ẩn, tệp trong thư mục ẩn (như `~/.ssh`) và mọi thứ Olaz tự lưu (tin nhắn, ảnh và tệp đã tải về bộ nhớ đệm, nhật ký, cài đặt) là bị từ chối. Một tin nhắn lừa được agent có thể làm nó gửi nhầm tệp riêng tư, nên chỉ chọn những cuộc trò chuyện bạn tin.
- **Agent tải được tệp về cả khi để "Chỉ đọc"**, vì tải về không gửi gì đi. Tệp chỉ vào thư mục Tải về, không ghi đè tệp có sẵn, và Olaz không mở hay chạy nó. Tệp người khác gửi có thể chứa mã độc hoặc lời viết để lừa agent.
- Trên Mac, lần đầu agent gửi tệp ở Màn hình nền, Tài liệu hoặc Tải về, macOS có thể hỏi bạn có cho Olaz đọc không.
- Trò chuyện ẩn không bao giờ lộ ra cho agent. Khi Olaz khóa màn hình, agent không làm được gì.
- Chỉ chương trình chạy bằng tài khoản máy tính của bạn mới nối vào được.
- **Agent vừa làm** hiện 10 việc mới nhất, bấm **Xem tất cả** để xem đủ 50. Thoát Olaz là danh sách này mất. Tắt **Cho agent dùng Olaz** là ngắt mọi agent ngay.

## Khi không được

| Thấy | Cách xử lý |
|---|---|
| Agent báo không nối được, hoặc "Olaz chưa mở, hoặc chưa bật Cài đặt ▸ Agent" | Mở Olaz, bật tính năng, rồi cho agent nối lại (thường là mở lại agent) |
| Danh sách trò chuyện rỗng, hoặc "Không có cuộc trò chuyện này…" | Thêm cuộc trò chuyện trong Cài đặt ▸ Agent |
| "Đã đủ 5 tin trong một phút…" | Chờ số giây được báo, hoặc tăng giới hạn |
| "Người dùng chỉ cho agent đọc." | Đổi **Chỉ đọc** sang một số tin mỗi phút |
| "Không có tệp này…" | Cho agent đường dẫn đầy đủ của tệp |
| "Olaz không cho agent gửi tệp ẩn…" | Tự gửi tệp đó trong Olaz |
| "Olaz không có quyền đọc tệp này…" | Trên Mac: Cài đặt hệ thống ▸ Quyền riêng tư & Bảo mật ▸ Tệp & Thư mục, bật cho Olaz |
| "Ảnh gốc quá lớn…" | Bảo agent dùng `download_file` với tin nhắn đó |
| "Tệp đã quá hạn trên máy chủ." | Zalo đã xóa tệp, không tải lại được nữa |
| "Không lưu được vào thư mục Tải về." | Kiểm tra ổ đĩa còn chỗ. Trên Mac, xem Olaz có quyền với thư mục Tải về không |
| "Cursor không đúng…" | Cho agent gọi lại `wait_for_messages` không có `cursor`, rồi xem tin vừa lỡ bằng `read_messages` |
| "Olaz đang khóa màn hình." | Mở khóa Olaz |
| "Không tải được ảnh." | Ảnh cũ có thể đã bị xóa trên máy chủ Zalo |

Để gỡ hẳn: `claude mcp remove --scope user olaz`, `codex mcp remove olaz`, `agy mcp remove olaz` hoặc `hermes mcp remove olaz`. Với ứng dụng Claude thì xóa mục `olaz` trong tệp cấu hình.

Vì sao làm theo cách này: ADR-042 trong [`rust/DECISIONS.md`](../rust/DECISIONS.md). Mã nguồn: `rust/crates/olaz-agent`.
