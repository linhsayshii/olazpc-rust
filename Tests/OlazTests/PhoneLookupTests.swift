import Testing
@testable import Olaz

@Suite struct PhoneLookupTests {
    @Test func recognizesPhoneNumbers() {
        #expect(PhoneLookup.query("0912345678") == "0912345678")
        #expect(PhoneLookup.query(" 0912 345 678 ") == "0912345678")
        #expect(PhoneLookup.query("+84 912-345-678") == "+84912345678")
        #expect(PhoneLookup.query("(091) 234.5678") == "0912345678")
    }

    @Test func rejectsOtherText() {
        #expect(PhoneLookup.query("1234") == nil)        // a hidden-chat PIN, not a number
        #expect(PhoneLookup.query("12345678") == nil)    // too short
        #expect(PhoneLookup.query("1234567890123456") == nil)
        #expect(PhoneLookup.query("Nhóm 0912345678") == nil)
        #expect(PhoneLookup.query("091+2345678") == nil)
        #expect(PhoneLookup.query("０９１２３４５６７８") == nil)
    }
}
