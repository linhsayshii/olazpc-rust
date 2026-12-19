//! Data of the official bank parser (Zalo PC 26.11, `main-dist/mainless-worker.js`, config module `NeSF`), kept in
//! the official order: the keyword trie is built in this order and a later duplicate replaces an earlier one.

/// `text|labelCode|group|m`, probability `1/m`. Codes: 2 phone, 3 ID card, 4 other number, 5 generic payment word,
/// 6..62 a bank (see [`BANKS`]). Groups: 2 generic word, 3 bank name. Two entries hold capitals and never match
/// (the input is lower-cased first); they are kept as the official list has them.
pub const KEYWORDS: &str = "Maritime|18|3|4;ab bank|29|3|2;abbank|29|3|2;abc bank|13|3|2;acb|13|3|2;acp|13|3|4;agibank|12|3|2;agiribank|12|3|2;agri bank|12|3|2;agriabank|12|3|2;agribak|12|3|2;agribank|12|3|2;an binh bank|29|3|2;ariabank|12|3|2;aribank|12|3|2;arigbank|12|3|2;atm|4|2|2;bac a bank|27|3|2;baca bank|27|3|2;ban viet bank|38|3|2;bank|5|2|2;banking|5|2|2;banviet bank|38|3|2;banvietbank|38|3|2;bao viet bank|40|3|2;baoviet bank|40|3|2;bidv|6|3|2;buu dien lien viet|23|3|2;bvbank|38|3|2;cake by vpbank|48|3|2;cake vpbank|48|3|2;call|2|2|2;can cuoc cd|3|2|2;cc|3|2|4;cc cong dan|3|2|2;cccd|3|2|2;chung minh nd|3|2|2;chung minh nhan dan|3|2|2;chung minh thu|3|2|2;chung minh thu nhan dan|3|2|2;chuyen khoan|5|2|2;chuyen tien|5|2|2;cimb|37|3|4;cm nd|3|2|2;cm nhan dan|3|2|2;cmnd|3|2|2;cmt|3|2|5;co-opbank|42|3|2;cong nghiep han quoc|53|3|4;cong nghiep han quoc ha noi|53|3|4;cong nghiep han quoc hcm|52|3|4;cong nghiep han quoc hn|53|3|4;cong nghiep han quoc ho chi minh|52|3|4;cong nghiep hq|53|3|4;cong nghiep hq ha noi|53|3|4;cong nghiep hq hcm|52|3|4;cong nghiep hq hn|53|3|4;cong nghiep hq ho chi minh|52|3|4;contact|2|2|2;coop bank|42|3|2;coopbank|42|3|2;d c|4|2|2;dai chung viet nam|25|3|4;dau khi toan cau|43|3|4;dau tu phat trien|6|3|2;dau tu va phat trien|6|3|2;dbs|51|3|4;dbsbank|51|3|2;dc|4|2|4;dia chi|4|2|2;dong a bank|31|3|2;donga bank|31|3|2;dongabank|31|3|2;dt pt|6|3|4;eximbank|22|3|2;goi|2|2|4;goi dien|2|2|2;goi lai|2|2|2;goi t|2|2|2;goi toi|2|2|2;goi vao|2|2|2;gp bank|43|3|2;gpbank|43|3|2;gribank|12|3|2;gui tien|5|2|2;hanggribank|12|3|2;hd bank|14|3|2;hdbank|14|3|2;hieu luc|4|2|5;hlbvn|46|3|2;hong leong bank|46|3|2;hop tac xa viet nam|42|3|5;hotline|2|2|2;hsbc|28|3|2;ibk|53|3|4;ibk ha noi|53|3|4;ibk hcm|52|3|4;ibk hn|53|3|4;ibk ho chi minh|52|3|4;id|4|2|2;imei|4|2|2;indovinabank|54|3|2;k bank|55|3|5;ka si korn|55|3|4;kasi korn|55|3|4;kasikorn|55|3|4;kbank|55|3|4;kien long|39|3|4;kien long bank|39|3|2;kienlongbank|39|3|2;kook min|57|3|4;kook min ha noi|57|3|4;kook min hcm|56|3|4;kook min hn|57|3|4;kook min ho chi minh|56|3|4;kookmin|57|3|4;kookmin bank ha noi|57|3|2;kookmin bank hcm|56|3|2;kookmin bank hn|57|3|2;kookmin bank ho chi minh|56|3|2;kookmin ha noi|57|3|4;kookmin hcm|56|3|4;kookmin hn|57|3|4;kookmin ho chi minh|56|3|4;kookminbank|57|3|2;kookminbank hcm|56|3|2;kookminbank hn|57|3|2;kookminhcm|56|3|4;kookminhn|57|3|4;koomin ha noi|57|3|4;koomin hcm|56|3|4;koomin hn|57|3|4;koomin ho chi minh|56|3|4;koominhcm|56|3|4;koominhn|57|3|4;l h|2|2|4;len den|4|2|2;lh|2|2|4;lh so|2|2|2;lien doanh viet nga|44|3|4;lien he|2|2|2;lien he so|2|2|2;lien lac|2|2|4;lien lac qua|2|2|2;lien lac so|2|2|4;lien viet post bank|23|3|2;lienviet|23|3|2;lienvietpostbank|23|3|2;lpb|23|3|4;lpbank|23|3|2;lvpb|23|3|2;ma don hang|4|2|2;ma nganh|4|2|2;ma so|4|2|2;ma so thue|4|2|2;ma xac minh|4|2|2;ma xac nhan|4|2|2;ma xac thuc|4|2|2;mb|10|3|4;mb bank|10|3|2;mb quan doi|10|3|2;mbank|10|3|2;mbb|10|3|4;mbbank|10|3|2;mbv|36|3|2;modern bank|36|3|2;modern bank vietnam|36|3|2;momo|2|2|2;msb|18|3|2;mtv cimb|37|3|4;mtv dai duong|36|3|2;mtv hong leong|46|3|2;mtv hsbc|28|3|2;mtv shinhan|47|3|2;mtv uob|32|3|2;mtv woori|26|3|4;nam a bank|34|3|2;namabank|34|3|2;ncb|35|3|4;ncb bank|35|3|2;ngan hang|5|2|2;ngan hang a chau|13|3|2;ngan hang an binh|29|3|2;ngan hang bac a|27|3|2;ngan hang ban viet|38|3|2;ngan hang bao viet|40|3|2;ngan hang cake|48|3|2;ngan hang cong thuong|7|3|2;ngan hang dong a|31|3|2;ngan hang dong nam a|20|3|2;ngan hang hang hai|18|3|2;ngan hang hd|14|3|2;ngan hang ky thuong|11|3|2;ngan hang mb|10|3|2;ngan hang nam a|34|3|2;ngan hang ngoai thuong|8|3|2;ngan hang ngoai thuong cong nghe so|50|3|2;ngan hang nong nghiep|12|3|2;ngan hang phuong dong|21|3|2;ngan hang public|59|3|2;ngan hang quan doi|10|3|2;ngan hang quoc dan|35|3|2;ngan hang quoc te|17|3|2;ngan hang so cake|48|3|2;ngan hang so ubank|49|3|2;ngan hang thinh vuong phat trien|45|3|2;ngan hang thinh vuong va phat trien|45|3|2;ngan hang thuong mai co phan|5|2|2;ngan hang thuong mai co phan ngoai thuong|8|3|2;ngan hang tien phong|24|3|2;ngan hang tmcp|5|2|2;ngan hang tmcp a chau|13|3|2;ngan hang tmcp an binh|29|3|2;ngan hang tmcp bac a|27|3|2;ngan hang tmcp ban viet|38|3|2;ngan hang tmcp bao viet|40|3|2;ngan hang tmcp cong thuong|7|3|2;ngan hang tmcp dong a|31|3|2;ngan hang tmcp hang hai|18|3|2;ngan hang tmcp ky thuong|11|3|2;ngan hang tmcp mb|10|3|2;ngan hang tmcp nam a|34|3|2;ngan hang tmcp ngoai thuong|8|3|2;ngan hang tmcp quan doi|10|3|2;ngan hang tmcp quoc dan|35|3|2;ngan hang tmcp quoc te|17|3|2;ngan hang tmcp tien phong|24|3|2;ngan hang tmcp viet a|30|3|2;ngan hang ubank|49|3|2;ngan hang viet a|30|3|2;ngan hang viet nam hien dai|36|3|2;ngan hang vietnam hien dai|36|3|2;ngan hang vn hien dai|36|3|2;ngan hang xuat nhap khau|22|3|2;ngay gd|4|2|2;ngay giao dich|4|2|2;nh|5|2|4;nh a chau|13|3|2;nh an binh|29|3|2;nh bac a|27|3|2;nh ban viet|38|3|2;nh bao viet|40|3|2;nh cong thuong|7|3|2;nh dong a|31|3|2;nh hang hai|18|3|2;nh ky thuong|11|3|2;nh mb|10|3|2;nh nam a|34|3|2;nh ngoai thuong|8|3|2;nh quan doi|10|3|2;nh quoc dan|35|3|2;nh thinh vuong phat trien|45|3|2;nh thinh vuong va phat trien|45|3|2;nh thuong mai co phan|5|2|2;nh thuong mai co phan ngoai thuong|8|3|2;nh tien phong|24|3|2;nh tmcp|5|2|2;nh tmcp a chau|13|3|2;nh tmcp an binh|29|3|2;nh tmcp bac a|27|3|2;nh tmcp ban viet|38|3|2;nh tmcp bao viet|40|3|2;nh tmcp cong thuong|7|3|2;nh tmcp dong a|31|3|2;nh tmcp hang hai|18|3|2;nh tmcp ky thuong|11|3|2;nh tmcp mb|10|3|2;nh tmcp nam a|34|3|2;nh tmcp ngoai thuong|8|3|2;nh tmcp quan doi|10|3|2;nh tmcp quoc dan|35|3|2;nh tmcp quoc te|17|3|2;nh tmcp tien phong|24|3|2;nh tmcp viet a|30|3|2;nh viet a|30|3|2;nhan tien|5|2|2;nhmb|10|3|2;nhtmcp|5|2|2;nhtmcp thinh vuong phat trien|45|3|2;nhtmcp thinh vuong va phat trien|45|3|2;nhtmcp tien phong|24|3|2;nn pt|12|3|4;nn pt nong thon|12|3|2;nnptnt|12|3|2;nong nghiep nong thon|12|3|4;nong nghiep phat trien|12|3|4;nong nghiep phat trien nong thon|12|3|2;nong nghiep va phat trien|12|3|2;nonghyup|58|3|4;ocb|21|3|2;ocb bank|21|3|2;otp|4|2|2;pg bank|45|3|2;pgbank|45|3|2;phone|2|2|2;public bank|59|3|2;publicbank|59|3|2;pv com bank|25|3|2;pvcom bank|25|3|2;pvcombank|25|3|2;quan doi mb|10|3|2;saccombank|16|3|2;sacom|16|3|2;sacom bank|16|3|2;sacombank|16|3|2;sacomdank|16|3|2;sai gon bank|41|3|2;sai gon cong thuong|41|3|4;sai gon ha noi|15|3|5;sai gon thuong tin|16|3|2;saigon bank|41|3|2;saigonbank|41|3|2;samcombank|16|3|2;saocombank|16|3|2;scb|19|3|2;sdt|2|2|2;sdt banking|4|2|2;sdt momo|4|2|2;seabank|20|3|2;shb|15|3|4;shbvn|15|3|2;shin han|47|3|5;shin han bank|47|3|2;shinhan|47|3|5;shinhan bank|47|3|2;shinhanbank|47|3|2;so can cuoc|3|2|2;so cc|3|2|2;so chung minh|3|2|2;so chung minh thu|3|2|2;so cm|3|2|2;so cmnd|3|2|2;so cmt|3|2|2;so dien thoai|2|2|2;so dt|2|2|2;so hieu|4|2|2;so id|4|2|2;so tai khoan|5|2|2;so the|4|2|2;so the cc|3|2|2;so the cccd|3|2|2;so tk|5|2|2;so zalo|2|2|2;standard chartered|60|3|4;standardchartered|60|3|4;stk|5|2|2;stk momo|4|2|2;stk zalopay|4|2|2;tai khoan|5|2|5;tcb|11|3|2;teachcombank|11|3|2;teccokbank|11|3|2;teccomebank|11|3|2;tech|11|3|5;techcom|11|3|4;techcom bank|11|3|2;techcombank|11|3|2;techcomebank|11|3|2;techconbank|11|3|2;techombank|11|3|2;teck|11|3|5;teck combank|11|3|2;teckcombank|11|3|2;teckconbank|11|3|2;tecombank|11|3|2;tetcombank|11|3|2;thanh toan|5|2|2;thoi gian|4|2|5;thong tin chuyen khoan|5|2|2;thuong mai a chau|13|3|2;thuong mai co phan ngoai thuong|8|3|2;tien phong bank|24|3|2;tienphong bank|24|3|2;timo|62|3|2;tk|5|2|5;tmcp a chau|13|3|2;tmcp bac a|27|3|2;tmcp ban viet|38|3|2;tmcp bao viet|40|3|2;tmcp bidv|6|3|2;tmcp cong thuong|7|3|2;tmcp dai chung|25|3|2;tmcp dong nam a|20|3|2;tmcp hang hai|18|3|2;tmcp ky thuong|11|3|2;tmcp mb|10|3|2;tmcp nam a|34|3|2;tmcp ngoai thuong|8|3|2;tmcp quan doi|10|3|2;tmcp quoc dan|35|3|2;tmcp sai gon|19|3|2;tmcp thinh vuong phat trien|45|3|2;tmcp thinh vuong va phat trien|45|3|2;tmcp tien phong|24|3|2;tmcp viet a|30|3|2;tnex|61|3|2;tnexbank|61|3|2;toa|4|2|4;toa nha|4|2|2;tong dai|2|2|2;tp bank|24|3|2;tpbank|24|3|2;tra tien|5|2|2;u bank|49|3|5;ubank|49|3|4;ubank by vpbank|49|3|2;ubank vpbank|49|3|2;united Oversea|32|3|2;united overseas|32|3|2;unitedoversea|32|3|2;unitedoverseas|32|3|4;uob|32|3|4;uobbank|32|3|2;vcb|8|3|2;vcb neo|50|3|2;vcbbank|8|3|2;vcbneo|50|3|2;verification code|4|2|2;vi momo|2|2|2;vib|17|3|2;viet a bank|30|3|2;viet bank|33|3|2;viet capital bank|38|3|2;viet com bank|8|3|2;viet combank|8|3|2;viet nam thinh vuong|9|3|4;viet nam thuong tin|33|3|2;viet tin bank|7|3|2;vieta bank|30|3|2;vietabank|30|3|2;vietbank|33|3|2;vietcapital bank|38|3|2;vietcom|8|3|4;vietcom bank|8|3|2;vietcombanh|8|3|2;vietcombank|8|3|2;vietin bank|7|3|2;vietinbank|7|3|2;vietpostbank|23|3|2;viettel money|2|2|2;viettel pay|2|2|2;viettelpay|2|2|2;viettibank|7|3|2;viettin bank|7|3|2;viettinbank|7|3|2;vimomo|2|2|2;vn thinh vuong|9|3|4;vp|9|3|5;vp bank|9|3|2;vpbank|9|3|2;vpbank cake|48|3|2;vpbank ubank|49|3|2;vrb|44|3|2;vtinbank|7|3|2;vtmoney|2|2|2;vtmony|2|2|2;vtpay|2|2|2;woori|26|3|2;xang dau petrolimex|45|3|5;zalo|2|2|2;zalo pay|2|2|2;zalopay|2|2|2;zlp|2|2|2;zlpay|2|2|2";

/// `n|input|outputs`: `input` is the window's `group` sequence (0 a number, 2 a generic word, 3 a bank name), each
/// output (split by space) the window indexes of one sub-window.
pub const PATTERNS: &str = "2|0,3,0,3|0,1 2,3;2|3,0,3,0|0,1 2,3;2|2,0,2,0|0,1 2,3;2|2,0,3,0|0,1,2 3;2|2,3,0,2,3,0|0,1,2 3,4,5;2|2,0,3,2,0,3|0,1,2 3,4,5;2|2,3,0,3,0|0,1,2 0,3,4;2|2,0,2,0,3|0,1 2,3,4;2|2,0,2,3,0|0,1 2,3,4;2|2,0,3,2,0|0,1,2 3,4;2|2,3,0,2,0|0,1,2 3,4;2|2,0,3,0,2|0,1,2 3,4;2|0,0,3|0 1,2;2|3,0,0|0,1 2;2|0,2,0,3|0 1,2,3;2|0,3,2,0|0 1,2,3;2|3,2,0,0|0,1,2 3;2|3,2,0,3,0|0,1,2 3,4;2|0,2,3,2,0|0,1 2,3,4;2|0,2,3,0,3|0,1,2 3,4;2|0,2,0,3|0,1 2,3;2|3,0,2,0|0,1 2,3;2|0,3,3,0|0,1 2,3;2|2,0,3,3,0|0,1,2 3,4;2|2,3,0,3,0|0,1,2 3,4;2|0,3,3,2,0|0,1 2,3,4;2|0,2,3,3,0|0,1,2 3,4;2|0,2,3,0,3,0|1,2,3 4,5;2|0,0,2,3,0,3,0|2,3,4 5,6;3|2,0,2,0,2,0|0,1 2,3 4,5;3|2,0,2,0,2,0,3|0,1 2,3 4,5,6;3|2,0,2,0,2,3,0|0,1 2,3 4,5,6;3|2,0,2,0,3,2,0|0,1 2,3,4 5,6;3|2,0,2,3,0,2,0|0,1 2,3,4 5,6;3|2,3,0,2,0,2,0|0,1,2 3,4 5,6;3|2,3,0,3,0,2,0|0,1,2 3,4 5,6;3|2,3,0,2,0,2,0,3|0,1,2 3,4 5,6,7;3|2,3,0,2,0,2,3,0|0,1,2 3,4 5,6,7;3|2,3,0,2,3,0,2,0|0,1,2 3,4,5 6,7;3|2,3,0,2,3,0,2,3,0|0,1,2 3,4,5 6,7,8;3|2,3,0,2,3,0,2,0,3|0,1,2 3,4,5 6,7,8;3|2,3,0,2,0,3,2,0|0,1,2 3,4,5 6,7;3|2,3,0,2,0,3,2,3,0|0,1,2 3,4,5 6,7,8;3|2,3,0,2,0,3,2,0,3|0,1,2 3,4,5 6,7,8;3|2,0,3,2,0,2,0|0,1,2 3,4 5,6;3|2,0,3,2,0,2,0,3|0,1,2 3,4 5,6,7;3|2,0,3,2,0,2,3,0|0,1,2 3,4 5,6,7;3|2,0,3,2,3,0,2,0|0,1,2 3,4,5 6,7;3|2,0,3,2,3,0,2,0,3|0,1,2 3,4,5 6,7,8;3|2,0,3,2,3,0,2,2,0|0,1,2 3,4,5 6,7,8;3|2,0,3,2,0,3,2,0|0,1,2 3,4,5 6,7;3|2,0,3,2,0,3,2,0,3|0,1,2 3,4,5 6,7,8;3|2,0,3,2,0,3,2,3,0|0,1,2 3,4,5 6,7,8;3|2,3,0,3,0,3,0|0,1,2 0,3,4 0,5,6;3|2,0,3,0,3,0|0,1 2,3 4,5;3|2,0,3,0,3,0,3|0,1,2 0,3,4 0,5,6;3|2,3,0,2,3,0,3,0|0,1,2 3,4,5 3,6,7;3|2,3,0,2,0,3,3,0|0,1,2 3,4,5 3,6,7;3|2,0,3,2,0,3,3,0|0,1,2 3,4,5 3,6,7;3|2,0,3,2,3,0,3,0|0,1,2 3,4,5 3,6,7;3|2,0,2,3,0,3,0|0,1 2,3,4 2,5,6;3|2,0,2,0,3,0,3|0,1 2,3,4 2,5,6;3|2,0,2,3,0,0,3|0,1 2,3,4 2,5,6;3|2,0,2,0,3,3,0|0,1 2,3,4 2,5,6;3|3,0,3,0,2,0|0,1 2,3 4,5;3|0,3,0,2,0,3|0,1 2,3 4,5;4|2,3,0,3,0,3,0,3,0|0,1,2 3,4 5,6 7,8;4|3,0,3,0,2,0,2,0|0,1 2,3 4,5 6,7;4|3,0,3,0,3,0,2,0|0,1 2,3 4,5 6,7;4|2,0,3,0,3,0,3,0|0,1 2,3 4,5 6,7";

/// Bank label code → (name, BIN), codes 6..62.
pub const BANKS: [(u8, &str, i64); 57] = [
    (6, "BIDV", 970418),
    (7, "VietinBank", 970415),
    (8, "Vietcombank", 970436),
    (9, "VPBank", 970432),
    (10, "MBBank", 970422),
    (11, "Techcombank", 970407),
    (12, "Agribank", 970405),
    (13, "ACB", 970416),
    (14, "HDBank", 970437),
    (15, "SHB", 970443),
    (16, "Sacombank", 970403),
    (17, "VIB", 970441),
    (18, "MSB", 970426),
    (19, "SCB", 970429),
    (20, "SeABank", 970440),
    (21, "OCB", 970448),
    (22, "Eximbank", 970431),
    (23, "LienVietPostBank", 970449),
    (24, "TPBank", 970423),
    (25, "PVcomBank", 970412),
    (26, "Woori", 970457),
    (27, "BacABank", 970409),
    (28, "HSBC", 458761),
    (29, "ABBANK", 970425),
    (30, "VietABank", 970427),
    (31, "DongABank", 970406),
    (32, "UnitedOverseas", 970458),
    (33, "VietBank", 970433),
    (34, "NamABank", 970428),
    (35, "NCB", 970419),
    (36, "MBV", 970414),
    (37, "CIMB", 422589),
    (38, "BVBank", 970454),
    (39, "KienLongBank", 970452),
    (40, "BaoVietBank", 970438),
    (41, "SaigonBank", 970400),
    (42, "COOPBANK", 970446),
    (43, "GPBank", 970408),
    (44, "VRB", 970421),
    (45, "PGBank", 970430),
    (46, "HongLeong", 970442),
    (47, "ShinhanBank", 970424),
    (48, "CAKE", 546034),
    (49, "Ubank", 546035),
    (50, "VCBNeo", 970444),
    (51, "DBSBank", 796500),
    (52, "IBK HCM", 970456),
    (53, "IBK HN", 970455),
    (54, "IndovinaBank", 970434),
    (55, "KBank", 668888),
    (56, "KookminHCM", 970463),
    (57, "KookminHN", 970462),
    (58, "Nonghyup", 801011),
    (59, "PublicBank", 970439),
    (60, "StandardChartered", 970410),
    (61, "TNEX", 963326),
    (62, "timo", 963388),
];
