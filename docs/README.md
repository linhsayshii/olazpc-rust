# Tài liệu Olaz / Documentation

**Người dùng**

- [Hướng dẫn sử dụng](user-guide.md): cài đặt, đăng nhập, nhắn tin, gọi điện, riêng tư, phím tắt, xử lý lỗi
- [Cho agent AI dùng Olaz (MCP)](agent-mcp.md): nối Claude, Codex, Antigravity, Hermes Agent
- [Có gì mới trong từng bản](../CHANGELOG.md)

**Developers**

- [Architecture](architecture.md): start here
- [Olaz for Linux](../linux/README.md): build, layout, what differs from the Mac
- [Releasing](RELEASING.md)
- [Wire protocol](../REVERSE-ENGINEERING-NOTES.md): signing, login, `zpw_ws` frames
- [Decisions (ADR)](../rust/DECISIONS.md) and [port status](../rust/MAP.md)
- Performance: [the app](app-performance.md), [scrolling in the Mac app](chat-scroll-perf.md)
- [Recovering global sender ids after a phone sync](gid-recovery.md)
