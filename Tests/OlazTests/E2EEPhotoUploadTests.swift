import Foundation
import Testing

@testable import Olaz

/// E2EE photo upload responses (live check 30/11: an E2EE 1-1 photo failed with "Tải ảnh mã hóa
/// lên thất bại." while an E2EE file went out). Official `getDataFromRes` (Zalo PC 26.11.10
/// compact-app-pc @ 8567200) accepts an HD upload by `photoId` + `hdUrl` alone; any other URL
/// may be absent or empty, and without one the URL arrives later as a `photo_success` push.
@Suite struct E2EEPhotoUploadTests {
    @Test func anyNonEmptyURLKeyCounts() {
        let hdOnly: [String: Any] = ["normalUrl": "", "hdUrl": "https://cdn.example.invalid/p_hd.jpg", "photoId": 7001]
        #expect(ZaloSessionClient.firstUploadURL(in: hdOnly, keys: ["normalUrl", "hdUrl", "rawUrl", "oriUrl"])
            == "https://cdn.example.invalid/p_hd.jpg")
        let nullNormal: [String: Any] = ["normalUrl": NSNull(), "oriUrl": "https://cdn.example.invalid/p_o.jpg"]
        #expect(ZaloSessionClient.firstUploadURL(in: nullNormal, keys: ["normalUrl", "hdUrl", "rawUrl", "oriUrl"])
            == "https://cdn.example.invalid/p_o.jpg")
        let none: [String: Any] = ["finished": 1, "photoId": 7002]
        #expect(ZaloSessionClient.firstUploadURL(in: none, keys: ["normalUrl", "hdUrl", "rawUrl", "oriUrl"]).isEmpty)
    }

    @Test func uploadShapeLogsKeysOnly() {
        let data: [String: Any] = ["hdUrl": "https://cdn.example.invalid/secret.jpg", "photoId": 7003, "finished": 1]
        let line = ZaloSessionClient.e2eePhotoUploadShape(step: "main", chunks: 1, data: data)
        #expect(line == "e2ee photo: upload step=main chunks=1 keys=[finished, hdUrl, photoId] photo_id=true url=true")
        #expect(!line.contains("cdn.example.invalid"))
        #expect(!line.contains("7003"))
    }
}
