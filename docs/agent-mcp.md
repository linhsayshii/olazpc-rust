# Cho agent AI dùng Olaz (MCP)

Agent AI trên máy của bạn (Claude, Codex, Antigravity, Hermes Agent hoặc agent khác nói được MCP) có thể đọc và nhắn tin Zalo qua Olaz đang mở. Agent không đăng nhập riêng nên không làm bạn bị đăng xuất. Dùng được trên Mac và Linux. Tính năng này tắt sẵn.

## Bật lên

1. Mở Olaz và đăng nhập, rồi vào **Cài đặt ▸ Agent** và bật **Cho agent dùng Olaz**.
2. Ở **Cuộc trò chuyện agent được dùng**, bấm **Thêm** và chọn từng cuộc trò chuyện. Lúc đầu chưa có cuộc nào, agent chỉ thấy những cuộc bạn chọn.
3. Ở **Agent được gửi**, chọn số tin mỗi phút: 5 (sẵn), 10, 20, 30 hoặc **Chỉ đọc, không gửi**.
4. Muốn agent gửi được tệp thì bấm **Chọn thư mục** ở **Thư mục agent được lấy tệp để gửi**. Lúc đầu chưa có thư mục nào, agent không gửi được tệp.
5. Nối agent theo mục dưới đây.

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
| `view_photo` | Xem ảnh trong một tin nhắn |
| `wait_for_messages` | Chờ tin mới của người khác, tối đa 50 giây mỗi lần |
| `send_message` | Gửi tin chữ, trả lời được một tin cụ thể |
| `send_file` | Gửi một tệp, ảnh hoặc video trong thư mục bạn đã chọn. Ảnh và video hiện như khi bạn tự gửi |
| `react` | Thả 👍 ❤️ 😆 😮 😢 😡 |
| `recall_message` | Thu hồi tin của bạn, trong vòng 24 giờ |

Agent chỉ đọc được tin Olaz đã lưu trên máy này. Agent chưa gửi được sticker hay cả thư mục, chưa tạo hay quản lý nhóm, và chưa tìm được trên mọi cuộc trò chuyện cùng lúc.

## Giới hạn và an toàn

- **Olaz không hỏi lại trước khi gửi.** Số tin mỗi phút tính chung tin nhắn, tệp và cảm xúc của mọi agent. Thu hồi không tính, nhưng cũng bị chặn khi để **Chỉ đọc**.
- **Nội dung agent đọc được gửi tới dịch vụ AI của agent đó**, kể cả tin mã hóa đầu cuối và ảnh.
- **Người nhắn cho bạn có thể viết tin để lừa agent** làm theo ý họ. Việc chọn ít cuộc trò chuyện và đặt giới hạn thấp chỉ giảm thiệt hại, không ngăn được hẳn.
- **Agent chỉ gửi được tệp trong thư mục bạn chọn** và các thư mục con. Tệp ẩn, dữ liệu của Olaz và liên kết trỏ ra ngoài đều bị từ chối. Nên dùng một thư mục riêng, chỉ để những tệp bạn muốn gửi. Agent nào tự chép được tệp trên máy (như Claude Code, Codex) thì vẫn có thể chép tệp khác vào đó, nên hãy để ý khi nó xin quyền.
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
| "Người dùng chưa chọn thư mục agent được lấy tệp…" | Chọn thư mục trong Cài đặt ▸ Agent |
| "Không có tệp này trong…" | Chuyển tệp vào thư mục đã chọn, hoặc nói đúng tên tệp cho agent |
| "Olaz đang khóa màn hình." | Mở khóa Olaz |
| "Không tải được ảnh." | Ảnh cũ có thể đã bị xóa trên máy chủ Zalo |

Để gỡ hẳn: `claude mcp remove --scope user olaz`, `codex mcp remove olaz`, `agy mcp remove olaz` hoặc `hermes mcp remove olaz`. Với ứng dụng Claude thì xóa mục `olaz` trong tệp cấu hình.

Vì sao làm theo cách này: ADR-042 trong [`rust/DECISIONS.md`](../rust/DECISIONS.md). Mã nguồn: `rust/crates/olaz-agent`.
