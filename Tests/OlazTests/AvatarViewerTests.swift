import Foundation
import Testing
@testable import Olaz

@Suite struct AvatarViewerTests {
    @Test func largestRewritesTalkAvatarHosts() {
        let user = URL(string: "https://s160-26-ava-talk.zadn.vn/1/abc.jpg?key=K&time=1802891962")!
        #expect(AvatarURL.largest(user).absoluteString == "https://s240-26-ava-talk.zadn.vn/1/abc.jpg?key=K&time=1802891962")
        let legacy = URL(string: "https://s120-ava-talk.zadn.vn/a/b/c/d/1/120/abc.jpg")!
        #expect(AvatarURL.largest(legacy).host == "s240-ava-talk.zadn.vn")
        let group = URL(string: "https://s120-ava-grp-talk.zadn.vn/x/abc.jpg")!
        #expect(AvatarURL.largest(group).host == "s240-ava-grp-talk.zadn.vn")
    }

    @Test func largestLeavesOtherURLsAlone() {
        for raw in ["https://cdn.example.invalid/me.jpg", "https://f21-zpc.zdn.vn/jpg/abc.jpg", "file:///tmp/a.jpg"] {
            let url = URL(string: raw)!
            #expect(AvatarURL.largest(url) == url)
        }
    }

    @Test func defaultAvatarIsNotViewable() {
        #expect(MediaViewerItem.avatar(url: URL(string: "https://s120-ava-talk.zadn.vn/default"), name: "A") == nil)
        #expect(MediaViewerItem.avatar(url: nil, name: "A") == nil)
        let item = MediaViewerItem.avatar(url: URL(string: "https://s160-26-ava-talk.zadn.vn/1/abc.jpg"), name: "Hải Yến", uid: "u123")
        #expect(item?.isAvatar == true)
        #expect(item?.isPhoto == true)
        #expect(item?.windowTitle == "Hải Yến")
        #expect(item?.media == .avatar(url: URL(string: "https://s160-26-ava-talk.zadn.vn/1/abc.jpg")!, uid: "u123"))
        let group = MediaViewerItem.avatar(url: URL(string: "https://s120-ava-grp-talk.zadn.vn/x.jpg"), name: "Nhóm", uid: "g500")
        #expect(group?.media == .avatar(url: URL(string: "https://s120-ava-grp-talk.zadn.vn/x.jpg")!, uid: nil))
    }
}
