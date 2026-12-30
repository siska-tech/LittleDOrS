//! Japanese keyboard kana labels for HID usage events.
pub fn kana_key(usage: u16, shift: bool) -> Option<char> {
    Some(match (usage, shift) {
        (0x20, true) => 'ぁ',
        (0x21, true) => 'ぅ',
        (0x22, true) => 'ぇ',
        (0x23, true) => 'ぉ',
        (0x24, true) => 'ゃ',
        (0x25, true) => 'ゅ',
        (0x26, true) => 'ょ',
        (0x27, true) => 'を',
        (0x08, true) => 'ぃ',
        (0x1d, true) => 'っ',
        (0x36, true) => '、',
        (0x37, true) => '。',
        (0x38, true) => '・',
        (0x30, true) => '「',
        (0x31 | 0x32, true) => '」',
        (0x04..=0x1d, _) => {
            let keys = [
                'ち', 'こ', 'そ', 'し', 'い', 'は', 'き', 'く', 'に', 'ま', 'の', 'り', 'も', 'み',
                'ら', 'せ', 'た', 'す', 'と', 'か', 'な', 'ひ', 'て', 'さ', 'ん', 'つ',
            ];
            keys[usize::from(usage - 0x04)]
        }
        (0x1e..=0x27, _) => {
            let digits = ['ぬ', 'ふ', 'あ', 'う', 'え', 'お', 'や', 'ゆ', 'よ', 'わ'];
            digits[usize::from(usage - 0x1e)]
        }
        (0x2d, _) => 'ほ',
        (0x2e, _) => 'へ',
        (0x2f, _) => '\u{3099}',
        (0x30, _) => '\u{309a}',
        (0x31 | 0x32, _) => 'む',
        (0x33, _) => 'れ',
        (0x34, _) => 'け',
        (0x36, _) => 'ね',
        (0x37, _) => 'る',
        (0x38, _) => 'め',
        (0x87, _) => 'ろ',
        (0x89, _) => 'ー',
        _ => return None,
    })
}
