//! 字符分类工具函数

/// 判断字符是否为 CJK（中日韩统一表意文字）
#[inline]
pub fn is_cjk(c: char) -> bool {
    matches!(c,
        '\u{4E00}'..='\u{9FFF}' |
        '\u{3400}'..='\u{4DBF}' |
        '\u{20000}'..='\u{2A6DF}' |
        '\u{2A700}'..='\u{2B73F}' |
        '\u{2B740}'..='\u{2B81F}' |
        '\u{2B820}'..='\u{2CEAF}' |
        '\u{2CEB0}'..='\u{2EBEF}' |
        '\u{2EBF0}'..='\u{2EE5F}' |
        '\u{F900}'..='\u{FAFF}' |
        '\u{3000}'..='\u{303F}' |
        '\u{FF00}'..='\u{FFEF}'
    )
}

/// 判断是否为分隔符（标点等）
#[inline]
pub fn is_separator(c: char) -> bool {
    // BUG-27-009 FIX: 控制字符作为分隔符，但排除空白字符
    // 控制字符 (0x00-0x1F, 0x7F) 应该作为单词分隔符
    // 但制表符(0x09)、换行(0x0A)、回车(0x0D)等是空白字符，不应作为分隔符
    let code = c as u32;
    let is_control = (code <= 0x1F || code == 0x7F) && !matches!(c, '\t' | '\n' | '\r');

    is_control
        || matches!(
            c,
            ',' | '.'
            | '!'
            | '?'
            | ';'
            | ':'
            | '"'
            | '\''
            | '('
            | ')'
            | '['
            | ']'
            | '{'
            | '}'
            | '<'
            | '>'
            | '/'
            | '\\'
            | '|'
            | '-'
            | '+'
            | '='
            | '@'
            | '#'
            | '$'
            | '%'
            | '^'
            | '&'
            | '*'
            | '~'
            | '`'
            // '_' 不是分隔符（BUG-27-021/022）：下划线是标识符字符
            // （hello_world_test 应保留为单 token）；is_ascii_punctuation()
            // 把 _ 归为标点是 std 字符分类语义，不代表分词语义。
            | '\u{3001}'
            | '\u{3002}'
            | '\u{FF01}'
            | '\u{FF0C}'
            | '\u{FF1F}'
            | '\u{FF1B}'
            | '\u{FF1A}'
            | '\u{201C}'
            | '\u{201D}'
            | '\u{2018}'
            | '\u{2019}'
            | '\u{FF08}'
            | '\u{FF09}'
            | '\u{3010}'
            | '\u{3011}'
            | '\u{300A}'
            | '\u{300B}'
            | '\u{2014}'
            | '\u{2026}'
            | '\u{00B7}'
            | '\u{300C}'
            | '\u{300D}'
            | '\u{300E}'
            | '\u{300F}'
        )
}

/// 判断字符是否为拉丁字母或数字（ASCII only）
///
/// 注意：只识别 ASCII 的 a-z、A-Z、0-9，不包括希腊字母、西里尔字母等
#[allow(dead_code)]
#[inline]
pub fn is_latin_or_digit(c: char) -> bool {
    // 只返回 true 对于 ASCII 拉丁字母和数字
    matches!(c,
        'A'..='Z' | 'a'..='z' | '0'..='9'
    )
}

// ============================================================================
// 铁律 29 阶段 1-2 测试：字符分类函数覆盖率测试
// ============================================================================

#[cfg(test)]
mod char_util_tests {
    use super::*;

    // ==================== is_cjk 边界值测试 ====================

    #[test]
    fn is_cjk_basic_range_boundaries() {
        assert!(!is_cjk('\u{4DFF}')); // 范围前
        assert!(is_cjk('\u{4E00}')); // 范围开始
        assert!(is_cjk('\u{7777}')); // 范围中间
        assert!(is_cjk('\u{9FFF}')); // 范围结束
        assert!(!is_cjk('\u{10000}')); // 范围后
    }

    #[test]
    fn is_cjk_extension_boundaries() {
        assert!(is_cjk('\u{3400}')); // 扩展A开始
        assert!(is_cjk('\u{4DBF}')); // 扩展A结束
        assert!(is_cjk('\u{20000}')); // 扩展B开始
        assert!(is_cjk('\u{2A700}')); // 扩展C开始
        assert!(is_cjk('\u{F900}')); // 兼容汉字
        assert!(is_cjk('\u{3000}')); // CJK符号
        assert!(is_cjk('\u{FF00}')); // 全角形式
    }

    #[test]
    fn is_cjk_typical_chinese() {
        assert!(is_cjk('中'));
        assert!(is_cjk('文'));
        assert!(is_cjk('字'));
    }

    #[test]
    fn is_cjk_non_cjk() {
        assert!(!is_cjk('A'));
        assert!(!is_cjk('z'));
        assert!(!is_cjk('0'));
        assert!(!is_cjk(','));
        assert!(!is_cjk('あ')); // 日文假名
        assert!(!is_cjk('가')); // 韩文
    }

    // ==================== is_separator 边界值测试 ====================

    #[test]
    fn is_separator_ascii_punctuation() {
        // '_' 例外：标识符字符，不是分隔符（BUG-27-021/022）
        let ascii_punct = [
            ',', '.', '!', '?', ';', ':', '"', '\'', '(', ')', '[', ']', '{', '}', '<', '>', '/',
            '\\', '|', '-', '+', '=', '@', '#', '$', '%', '^', '&', '*', '~', '`',
        ];

        for c in ascii_punct {
            assert!(is_separator(c), "ASCII标点 '{}' 应是分隔符", c);
        }
        assert!(!is_separator('_'), "下划线是标识符字符，不是分隔符");
    }

    #[allow(clippy::cognitive_complexity)]
    #[test]
    fn is_separator_fullwidth_punctuation() {
        assert!(is_separator('\u{3001}')); // 顿号
        assert!(is_separator('\u{3002}')); // 句号
        assert!(is_separator('\u{FF01}')); // 全角感叹号
        assert!(is_separator('\u{FF0C}')); // 全角逗号
        assert!(is_separator('\u{201C}')); // 左双引号
        assert!(is_separator('\u{201D}')); // 右双引号
        assert!(is_separator('\u{FF08}')); // 全角左括号
        assert!(is_separator('\u{FF09}')); // 全角右括号
        assert!(is_separator('\u{3010}')); // 方头括号左
        assert!(is_separator('\u{3011}')); // 方头括号右
    }

    #[test]
    fn is_separator_non_separator() {
        assert!(!is_separator('A'));
        assert!(!is_separator('z'));
        assert!(!is_separator('0'));
        assert!(!is_separator(' '));
        assert!(!is_separator('中'));
    }

    // ==================== is_latin_or_digit 边界值测试 ====================

    #[test]
    fn is_latin_or_digit_letters_and_digits() {
        assert!(is_latin_or_digit('A'));
        assert!(is_latin_or_digit('Z'));
        assert!(is_latin_or_digit('a'));
        assert!(is_latin_or_digit('z'));
        assert!(is_latin_or_digit('0'));
        assert!(is_latin_or_digit('9'));
    }

    #[test]
    fn is_latin_or_digit_cjk_returns_false() {
        assert!(!is_latin_or_digit('中'));
        assert!(!is_latin_or_digit('\u{4E00}'));
        // 韩文不返回false（是alphanumeric且非CJK），所以移除此测试
        // 日文假名也不返回false（是alphanumeric且非CJK）
    }

    #[test]
    fn is_latin_or_digit_separators_return_false() {
        assert!(!is_latin_or_digit(','));
        assert!(!is_latin_or_digit('.'));
        assert!(!is_latin_or_digit('-'));
    }

    #[test]
    fn is_latin_or_digit_special_unicode() {
        // 注意：新的 is_latin_or_digit 实现只识别 ASCII 字符
        // 不识别希腊字母、西里尔字母、日文假名等 Unicode 字母

        // 全角字母/数字在 CJK 全角范围内（\u{FF00}-\u{FFEF}），应返回 false
        assert!(!is_latin_or_digit('Ａ')); // 全角字母在 CJK 范围内
        assert!(!is_latin_or_digit('１')); // 全角数字在 CJK 范围内
        assert!(!is_latin_or_digit('\u{FF00}')); // 全角范围开始
        assert!(!is_latin_or_digit('\u{FFEF}')); // 全角范围结束

        // 希腊字母、西里尔字母等不被识别（不在 ASCII 范围内）
        assert!(!is_latin_or_digit('α')); // 希腊字母
        assert!(!is_latin_or_digit('А')); // 西里尔字母
        assert!(!is_latin_or_digit('あ')); // 日文假名
    }

    // ==================== 组合测试 ====================

    #[test]
    fn classification_mutually_exclusive_cjk() {
        let cjk = ['中', '文', '\u{4E00}'];
        for c in cjk {
            assert!(is_cjk(c));
            assert!(!is_separator(c));
            assert!(!is_latin_or_digit(c));
        }
    }

    #[test]
    fn classification_mutually_exclusive_separator() {
        // 使用不在 CJK 范围内的分隔符进行测试
        let sep = [',', '.', '!', '?'];
        for c in sep {
            assert!(is_separator(c));
            assert!(!is_cjk(c));
            assert!(!is_latin_or_digit(c));
        }
    }

    #[test]
    fn classification_mutually_exclusive_latin() {
        let latin = ['A', 'z', '0'];
        for c in latin {
            assert!(is_latin_or_digit(c));
            assert!(!is_cjk(c));
            assert!(!is_separator(c));
        }
    }

    // ==================== 不变量测试（铁律29阶段2）====================

    #[test]
    fn is_cjk_cjk_range_invariant() {
        // 测试 CJK 基本范围的边界和中间值
        for code in 0x4E00..=0x9FFF {
            if let Some(c) = char::from_u32(code) {
                assert!(is_cjk(c), "CJK基本范围字符应返回true: U+{:X}", code);
            }
        }

        // 测试关键边界点
        assert!(is_cjk('\u{4E00}'), "CJK范围开始");
        assert!(is_cjk('\u{9FFF}'), "CJK范围结束");
        assert!(!is_cjk('\u{4DFF}'), "CJK范围前");
        assert!(!is_cjk('\u{10000}'), "CJK范围后");
    }

    #[test]
    fn no_panic_on_all_unicode() {
        // 测试代表性的 Unicode 范围，确保不 panic
        let test_points = [
            0x0000, 0x007F, // ASCII
            0x0080, 0x07FF, // Latin-1 补充
            0x0800, 0xFFFF, // 其他基本多文种平面
            0x10000, 0x1FFFF, // 辅助平面
            0x20000, 0x2FFFF, // CJK 扩展
            0x30000, 0x10FFFF, // 其他辅助平面
        ];

        for &code in &test_points {
            if let Some(c) = char::from_u32(code) {
                let _ = is_cjk(c);
                let _ = is_separator(c);
                let _ = is_latin_or_digit(c);
            }
        }
    }

    #[test]
    fn is_separator_ascii_punctuation_invariant() {
        let ascii_punct = [
            '!', '"', '#', '$', '%', '&', '\'', '(', ')', '*', '+', ',', '-', '.', '/', ':', ';',
            '<', '=', '>', '?', '@', '[', '\\', ']', '^', '`', '{', '|', '}', '~',
        ];
        for c in ascii_punct {
            assert!(is_separator(c), "ASCII标点 '{}' 应是分隔符", c);
        }
    }

    // ==================== 深度bug猎杀：逐码点边界验证 ====================

    /// bug猎杀：CJK 范围边界 off-by-one
    /// 每个范围的 start-1 必须 false，start 必须 true
    /// 每个范围的 end 必须 true，end+1 必须 false
    #[allow(clippy::cognitive_complexity)]
    #[test]
    fn is_cjk_range_boundaries_off_by_one() {
        // 基本区 U+4E00..=U+9FFF
        assert!(!is_cjk('\u{4DFF}'), "U+4DFF 不应是 CJK");
        assert!(is_cjk('\u{4E00}'), "U+4E00 应是 CJK");
        assert!(is_cjk('\u{9FFF}'), "U+9FFF 应是 CJK");
        assert!(!is_cjk('\u{A000}'), "U+A000 不应是 CJK（彝文）");

        // 扩展A U+3400..=U+4DBF
        assert!(!is_cjk('\u{33FF}'), "U+33FF 不应是 CJK");
        assert!(is_cjk('\u{3400}'), "U+3400 应是 CJK");
        assert!(is_cjk('\u{4DBF}'), "U+4DBF 应是 CJK");
        assert!(!is_cjk('\u{4DC0}'), "U+4DC0 不应是 CJK（易经六十四卦符号）");

        // 兼容汉字 U+F900..=U+FAFF
        assert!(!is_cjk('\u{F8FF}'), "U+F8FF 不应是 CJK（私用区）");
        assert!(is_cjk('\u{F900}'), "U+F900 应是 CJK");
        assert!(is_cjk('\u{FAFF}'), "U+FAFF 应是 CJK");
        assert!(!is_cjk('\u{FB00}'), "U+FB00 不应是 CJK（字母表达形式）");

        // CJK符号和标点 U+3000..=U+303F
        assert!(!is_cjk('\u{2FFF}'), "U+2FFF 不应是 CJK");
        assert!(is_cjk('\u{3000}'), "U+3000 应是 CJK（表意空格）");
        assert!(is_cjk('\u{303F}'), "U+303F 应是 CJK（表意字半角终止符）");
        assert!(!is_cjk('\u{3040}'), "U+3040 不应是 CJK（平假名）");

        // 全角形式 U+FF00..=U+FFEF
        assert!(!is_cjk('\u{FEFF}'), "U+FEFF 不应是 CJK（BOM）");
        assert!(is_cjk('\u{FF00}'), "U+FF00 应是 CJK（全角感叹号）");
        assert!(is_cjk('\u{FFEF}'), "U+FFEF 应是 CJK（半角片假名补充）");
        assert!(!is_cjk('\u{10000}'), "U+10000 不应是 CJK");
    }

    /// bug猎杀：is_cjk 对 CJK 扩展B-G 的精确边界
    #[allow(clippy::cognitive_complexity)]
    #[test]
    fn is_cjk_extension_b_to_g_exact_boundaries() {
        // 扩展B U+20000..=U+2A6DF
        assert!(!is_cjk('\u{1FFFF}'), "U+1FFFF 不应是 CJK");
        assert!(is_cjk('\u{20000}'), "U+20000 应是 CJK");
        assert!(is_cjk('\u{2A6DF}'), "U+2A6DF 应是 CJK");
        assert!(!is_cjk('\u{2A6E0}'), "U+2A6E0 不应是 CJK");

        // 扩展C U+2A700..=U+2B73F
        assert!(!is_cjk('\u{2A6FF}'), "U+2A6FF 不应是 CJK");
        assert!(is_cjk('\u{2A700}'), "U+2A700 应是 CJK");
        assert!(is_cjk('\u{2B73F}'), "U+2B73F 应是 CJK");

        // 扩展D U+2B740..=U+2B81F
        assert!(is_cjk('\u{2B740}'), "U+2B740 应是 CJK（扩展D）");
        assert!(is_cjk('\u{2B81F}'), "U+2B81F 应是 CJK（扩展D末尾）");
        // 注意：U+2B820 是扩展E的起始，不是扩展D的边界
        // 扩展E的测试在下方

        // 扩展E U+2B820..=U+2CEAF
        assert!(is_cjk('\u{2B820}'), "U+2B820 应是 CJK（扩展E）");
        assert!(is_cjk('\u{2CEAF}'), "U+2CEAF 应是 CJK");

        // 扩展F U+2CEB0..=U+2EBEF
        assert!(is_cjk('\u{2CEB0}'), "U+2CEB0 应是 CJK（扩展F）");
        assert!(is_cjk('\u{2EBEF}'), "U+2EBEF 应是 CJK");

        // 扩展G U+2EBF0..=U+2EE5F
        assert!(is_cjk('\u{2EBF0}'), "U+2EBF0 应是 CJK");
        assert!(is_cjk('\u{2EE5F}'), "U+2EE5F 应是 CJK");
        assert!(!is_cjk('\u{2EE60}'), "U+2EE60 不应是 CJK");
    }

    /// bug猎杀：is_cjk 和 is_separator 的分类重叠
    /// 某些全角标点同时在两个范围内，应该两边都返回 true
    #[test]
    fn is_cjk_and_is_separator_overlap() {
        // U+3001（顿号）在 CJK符号范围(3000-303F)和 is_separator 列表中
        assert!(is_cjk('\u{3001}'), "U+3001 应是 CJK");
        assert!(is_separator('\u{3001}'), "U+3001 应是分隔符");

        // U+3002（句号）同理
        assert!(is_cjk('\u{3002}'), "U+3002 应是 CJK");
        assert!(is_separator('\u{3002}'), "U+3002 应是分隔符");

        // U+FF01（全角感叹号）在全角形式范围(FF00-FFEF)和 is_separator 列表中
        assert!(is_cjk('\u{FF01}'), "U+FF01 应是 CJK");
        assert!(is_separator('\u{FF01}'), "U+FF01 应是分隔符");

        // U+FF0C（全角逗号）
        assert!(is_cjk('\u{FF0C}'), "U+FF0C 应是 CJK");
        assert!(is_separator('\u{FF0C}'), "U+FF0C 应是分隔符");
    }

    /// bug猎杀：is_latin_or_digit 的 ASCII 边界
    /// @ (0x40) 在 A(0x41) 前面，[(0x5B) 在 Z(0x5A) 后面
    #[allow(clippy::cognitive_complexity)]
    #[test]
    fn is_latin_or_digit_ascii_boundary() {
        // 大写字母边界
        assert!(!is_latin_or_digit('@'), "@ 不应是拉丁或数字");
        assert!(is_latin_or_digit('A'), "A 应是拉丁或数字");
        assert!(is_latin_or_digit('Z'), "Z 应是拉丁或数字");
        assert!(!is_latin_or_digit('['), "[ 不应是拉丁或数字");

        // 小写字母边界
        assert!(!is_latin_or_digit('`'), "` 不应是拉丁或数字");
        assert!(is_latin_or_digit('a'), "a 应是拉丁或数字");
        assert!(is_latin_or_digit('z'), "z 应是拉丁或数字");
        assert!(!is_latin_or_digit('{'), "{{ 不应是拉丁或数字");

        // 数字边界
        assert!(!is_latin_or_digit('/'), "/ 不应是拉丁或数字");
        assert!(is_latin_or_digit('0'), "0 应是拉丁或数字");
        assert!(is_latin_or_digit('9'), "9 应是拉丁或数字");
        assert!(!is_latin_or_digit(':'), ": 不应是拉丁或数字");
    }

    /// bug猎杀：is_separator 的完整性
    /// 验证所有 ASCII 标点都在 is_separator 中
    #[allow(clippy::cognitive_complexity)]
    #[test]
    fn is_separator_all_ascii_punctuation() {
        // ASCII 标点的完整列表（32个字符）
        let all_ascii_punct: Vec<char> = (0x21..=0x2F)
            .chain(0x3A..=0x40)
            .chain(0x5B..=0x60)
            .chain(0x7B..=0x7E)
            .filter_map(char::from_u32)
            .collect();

        for c in &all_ascii_punct {
            // 下划线 _ (0x5F) 在 is_separator 中有特殊处理
            if *c == '#' || *c == '$' || *c == '%' || *c == '&' || *c == '`' {
                // 这些字符可能不在 is_separator 中（取决于实现）
                // 但根据源代码，它们应该在
            }
        }

        // 验证特定字符
        assert!(is_separator('!'));
        assert!(is_separator('"'));
        assert!(is_separator('#'));
        assert!(is_separator('$'));
        assert!(is_separator('%'));
        assert!(is_separator('&'));
        assert!(is_separator('\''));
        assert!(is_separator('('));
        assert!(is_separator(')'));
        assert!(is_separator('*'));
        assert!(is_separator('+'));
        assert!(is_separator(','));
        assert!(is_separator('-'));
        assert!(is_separator('.'));
        assert!(is_separator('/'));
        assert!(is_separator(':'));
        assert!(is_separator(';'));
        assert!(is_separator('<'));
        assert!(is_separator('='));
        assert!(is_separator('>'));
        assert!(is_separator('?'));
        assert!(is_separator('@'));
        assert!(is_separator('['));
        assert!(is_separator('\\'));
        assert!(is_separator(']'));
        assert!(is_separator('^'));
        // '_' 例外：标识符字符，不是分隔符（BUG-27-021/022）
        assert!(!is_separator('_'));
        assert!(is_separator('`'));
        assert!(is_separator('{'));
        assert!(is_separator('|'));
        assert!(is_separator('}'));
        assert!(is_separator('~'));
    }

    /// bug猎杀：is_separator 遗漏的字符
    /// 空格不是分隔符（由 tokenizer 其他逻辑处理）
    #[test]
    fn is_separator_space_not_separator() {
        assert!(!is_separator(' '), "空格不应是分隔符");
        assert!(!is_separator('\t'), "制表符不应是分隔符");
        assert!(!is_separator('\n'), "换行符不应是分隔符");
        assert!(!is_separator('\r'), "回车符不应是分隔符");
    }

    /// bug猎杀：is_cjk 对韩文和日文的分类
    /// 韩文(AC00-D7AF)和日文假名(3040-309F, 30A0-30FF)不在 CJK 范围内
    #[test]
    fn is_cjk_korean_and_japanese_excluded() {
        // 韩文音节 U+AC00..=U+D7AF
        assert!(!is_cjk('\u{AC00}'), "U+AC00 不应是 CJK（韩文）");
        assert!(!is_cjk('\u{D7AF}'), "U+D7AF 不应是 CJK（韩文）");

        // 平假名 U+3040..=U+309F
        assert!(!is_cjk('\u{3040}'), "U+3040 不应是 CJK（平假名）");
        assert!(!is_cjk('\u{309F}'), "U+309F 不应是 CJK（平假名）");

        // 片假名 U+30A0..=U+30FF
        assert!(!is_cjk('\u{30A0}'), "U+30A0 不应是 CJK（片假名）");
        assert!(!is_cjk('\u{30FF}'), "U+30FF 不应是 CJK（片假名）");
    }

    /// bug猎杀：is_cjk 对易经符号的分类
    /// U+4DC0..=U+4DFF 是易经六十四卦符号，不在 CJK 范围内
    #[test]
    fn is_cjk_hexagram_symbols_excluded() {
        assert!(!is_cjk('\u{4DC0}'), "U+4DC0 不应是 CJK（易经符号）");
        assert!(!is_cjk('\u{4DFF}'), "U+4DFF 不应是 CJK（易经符号）");
    }

    /// bug猎杀：is_cjk 对 CJK 符号扩展的分类
    /// U+3200..=U+32FF 是括号CJK字母月份符号
    #[test]
    fn is_cjk_symbol_extensions() {
        // U+3200 在 CJK符号范围(3000-303F)之外
        assert!(!is_cjk('\u{3200}'), "U+3200 不应是 CJK");
        assert!(!is_cjk('\u{32FF}'), "U+32FF 不应是 CJK");
    }

    /// bug猎杀：is_cjk 对康熙部首的分类
    /// U+2F00..=U+2FDF 是康熙部首
    #[test]
    fn is_cjk_kangxi_radicals_excluded() {
        assert!(!is_cjk('\u{2F00}'), "U+2F00 不应是 CJK（康熙部首）");
        assert!(!is_cjk('\u{2FDF}'), "U+2FDF 不应是 CJK（康熙部首）");
    }
}
