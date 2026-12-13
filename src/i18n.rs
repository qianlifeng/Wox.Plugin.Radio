use std::collections::HashMap;
use std::sync::OnceLock;

const EN_US_JSON: &str = include_str!("../lang/en_US.json");
const ZH_CN_JSON: &str = include_str!("../lang/zh_CN.json");
const RU_RU_JSON: &str = include_str!("../lang/ru_RU.json");
const PT_BR_JSON: &str = include_str!("../lang/pt_BR.json");
const KO_KR_JSON: &str = include_str!("../lang/ko_KR.json");
const JA_JP_JSON: &str = include_str!("../lang/ja_JP.json");

#[derive(Debug, Clone)]
pub enum MessageValue {
    Text(String),
    Number(i64),
    Nested(Box<RadioMessage>),
}

#[derive(Debug, Clone)]
pub struct RadioMessage {
    pub key: &'static str,
    pub values: Vec<(&'static str, MessageValue)>,
}

impl RadioMessage {
    pub fn key(key: &'static str) -> Self {
        Self {
            key,
            values: Vec::new(),
        }
    }

    pub fn with(mut self, name: &'static str, value: impl Into<MessageValue>) -> Self {
        self.values.push((name, value.into()));
        self
    }
}

impl From<String> for MessageValue {
    fn from(value: String) -> Self {
        Self::Text(value)
    }
}

impl From<&str> for MessageValue {
    fn from(value: &str) -> Self {
        Self::Text(value.to_string())
    }
}

impl From<i64> for MessageValue {
    fn from(value: i64) -> Self {
        Self::Number(value)
    }
}

impl From<usize> for MessageValue {
    fn from(value: usize) -> Self {
        Self::Number(value as i64)
    }
}

impl From<RadioMessage> for MessageValue {
    fn from(value: RadioMessage) -> Self {
        Self::Nested(Box::new(value))
    }
}

#[derive(Debug, Clone)]
pub struct RadioLocale {
    pub tag: &'static str,
    messages: HashMap<String, String>,
}

struct LocaleRegistry {
    en: RadioLocale,
    zh: RadioLocale,
    ru: RadioLocale,
    pt: RadioLocale,
    ko: RadioLocale,
    ja: RadioLocale,
}

static REGISTRY: OnceLock<LocaleRegistry> = OnceLock::new();

fn parse_catalog(raw: &str, radio_name: &str) -> HashMap<String, String> {
    let mut map: HashMap<String, String> = serde_json::from_str(raw).unwrap_or_default();
    map.insert("radio_name".to_string(), radio_name.to_string());
    map
}

fn registry() -> &'static LocaleRegistry {
    REGISTRY.get_or_init(|| LocaleRegistry {
        en: RadioLocale {
            tag: "en-US",
            messages: parse_catalog(EN_US_JSON, "Radio"),
        },
        zh: RadioLocale {
            tag: "zh-CN",
            messages: parse_catalog(ZH_CN_JSON, "电台"),
        },
        ru: RadioLocale {
            tag: "ru-RU",
            messages: parse_catalog(RU_RU_JSON, "Радио"),
        },
        pt: RadioLocale {
            tag: "pt-BR",
            messages: parse_catalog(PT_BR_JSON, "Rádio"),
        },
        ko: RadioLocale {
            tag: "ko-KR",
            messages: parse_catalog(KO_KR_JSON, "라디오"),
        },
        ja: RadioLocale {
            tag: "ja-JP",
            messages: parse_catalog(JA_JP_JSON, "ラジオ"),
        },
    })
}

pub fn english() -> &'static RadioLocale {
    &registry().en
}

pub fn chinese() -> &'static RadioLocale {
    &registry().zh
}

pub fn radio_locale(tag: &str) -> &'static RadioLocale {
    let reg = registry();
    match tag.trim() {
        "zh-CN" | "zh_CN" => &reg.zh,
        "ru-RU" | "ru_RU" => &reg.ru,
        "pt-BR" | "pt_BR" => &reg.pt,
        "ko-KR" | "ko_KR" => &reg.ko,
        "ja-JP" | "ja_JP" => &reg.ja,
        _ => &reg.en,
    }
}

impl RadioLocale {
    pub fn t(&self, key: &str) -> String {
        self.t_values(key, &[])
    }

    pub fn t_msg(&self, msg: &RadioMessage) -> String {
        self.t_values(msg.key, &msg.values)
    }

    pub fn t_values(&self, key: &str, values: &[(&str, MessageValue)]) -> String {
        let template = self
            .messages
            .get(key)
            .or_else(|| english().messages.get(key))
            .map(|s| s.as_str())
            .unwrap_or(key);
        if values.is_empty() {
            return template.to_string();
        }
        let mut out = template.to_string();
        for (name, val) in values {
            let placeholder = format!("{{{name}}}");
            if out.contains(&placeholder) {
                let replacement = match val {
                    MessageValue::Text(s) => s.clone(),
                    MessageValue::Number(n) => self.format_number(*n),
                    MessageValue::Nested(inner) => self.t_msg(inner),
                };
                out = out.replace(&placeholder, &replacement);
            }
        }
        out
    }

    pub fn format_number(&self, n: i64) -> String {
        let sep = match self.tag {
            "ru-RU" => ' ',
            "pt-BR" => '.',
            _ => ',',
        };
        let negative = n < 0;
        let digits = n.unsigned_abs().to_string();
        let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
        for (i, ch) in digits.chars().rev().enumerate() {
            if i > 0 && i % 3 == 0 {
                grouped.push(sep);
            }
            grouped.push(ch);
        }
        if negative {
            grouped.push('-');
        }
        grouped.chars().rev().collect()
    }

    pub fn percent(&self, value: i32) -> String {
        format!("{value}%")
    }

    pub fn genre<'a>(&self, value: &'a str) -> String {
        let key = match value.trim().to_ascii_lowercase().as_str() {
            "music" => Some("genre_music"),
            "news" => Some("genre_news"),
            "pop" => Some("genre_pop"),
            "rock" => Some("genre_rock"),
            "jazz" => Some("genre_jazz"),
            "classical" => Some("genre_classical"),
            "talk" => Some("genre_talk"),
            "oldies" => Some("genre_oldies"),
            _ => None,
        };
        match key {
            Some(k) => self.t(k),
            None => value.to_string(),
        }
    }

    pub fn language(&self, value: &str) -> String {
        let norm = value.trim().to_ascii_lowercase();
        let entry = LANGUAGE_NAMES.iter().find(|(k, _)| *k == norm);
        match entry {
            Some((_, names)) => pick_locale_name(self.tag, names).to_string(),
            None => value.to_string(),
        }
    }

    pub fn country(&self, code: &str, fallback: &str) -> String {
        let upper = code.trim().to_ascii_uppercase();
        if upper.len() == 2 && upper.bytes().all(|b| b.is_ascii_uppercase()) {
            if let Some((_, names)) = COUNTRY_NAMES.iter().find(|(c, _)| *c == upper) {
                return pick_locale_name(self.tag, names).to_string();
            }
        }
        if !fallback.is_empty() {
            fallback.to_string()
        } else {
            code.to_string()
        }
    }
}

fn pick_locale_name<'a>(tag: &str, names: &'a [&'a str; 6]) -> &'a str {
    match tag {
        "zh-CN" => names[1],
        "ru-RU" => names[2],
        "pt-BR" => names[3],
        "ko-KR" => names[4],
        "ja-JP" => names[5],
        _ => names[0],
    }
}

// [en-US, zh-CN, ru-RU, pt-BR, ko-KR, ja-JP]
const LANGUAGE_NAMES: &[(&str, [&str; 6])] = &[
    (
        "arabic",
        [
            "Arabic",
            "阿拉伯语",
            "Арабский",
            "Árabe",
            "아랍어",
            "アラビア語",
        ],
    ),
    (
        "chinese",
        ["Chinese", "中文", "Китайский", "Chinês", "중국어", "中国語"],
    ),
    (
        "dutch",
        [
            "Dutch",
            "荷兰语",
            "Нидерландский",
            "Holandês",
            "네덜란드어",
            "オランダ語",
        ],
    ),
    (
        "english",
        ["English", "英语", "Английский", "Inglês", "영어", "英語"],
    ),
    (
        "french",
        [
            "French",
            "法语",
            "Французский",
            "Francês",
            "프랑스어",
            "フランス語",
        ],
    ),
    (
        "german",
        ["German", "德语", "Немецкий", "Alemão", "독일어", "ドイツ語"],
    ),
    (
        "hindi",
        [
            "Hindi",
            "印地语",
            "Хинди",
            "Híndi",
            "힌디어",
            "ヒンディー語",
        ],
    ),
    (
        "italian",
        [
            "Italian",
            "意大利语",
            "Итальянский",
            "Italiano",
            "이탈리아어",
            "イタリア語",
        ],
    ),
    (
        "japanese",
        [
            "Japanese",
            "日语",
            "Японский",
            "Japonês",
            "일본어",
            "日本語",
        ],
    ),
    (
        "korean",
        ["Korean", "韩语", "Корейский", "Coreano", "한국어", "韓国語"],
    ),
    (
        "portuguese",
        [
            "Portuguese",
            "葡萄牙语",
            "Португальский",
            "Português",
            "포르투갈어",
            "ポルトガル語",
        ],
    ),
    (
        "russian",
        [
            "Russian",
            "俄语",
            "Русский",
            "Russo",
            "러시아어",
            "ロシア語",
        ],
    ),
    (
        "spanish",
        [
            "Spanish",
            "西班牙语",
            "Испанский",
            "Espanhol",
            "스페인어",
            "スペイン語",
        ],
    ),
    (
        "turkish",
        [
            "Turkish",
            "土耳其语",
            "Турецкий",
            "Turco",
            "터키어",
            "トルコ語",
        ],
    ),
];

// Top common radio-browser country codes: [en-US, zh-CN, ru-RU, pt-BR, ko-KR, ja-JP]
const COUNTRY_NAMES: &[(&str, [&str; 6])] = &[
    (
        "AR",
        [
            "Argentina",
            "阿根廷",
            "Аргентина",
            "Argentina",
            "아르헨티나",
            "アルゼンチン",
        ],
    ),
    (
        "AT",
        [
            "Austria",
            "奥地利",
            "Австрия",
            "Áustria",
            "오스트리아",
            "オーストリア",
        ],
    ),
    (
        "AU",
        [
            "Australia",
            "澳大利亚",
            "Австралия",
            "Austrália",
            "호주",
            "オーストラリア",
        ],
    ),
    (
        "BE",
        [
            "Belgium",
            "比利时",
            "Бельгия",
            "Bélgica",
            "벨기에",
            "ベルギー",
        ],
    ),
    (
        "BR",
        ["Brazil", "巴西", "Бразилия", "Brasil", "브라질", "ブラジル"],
    ),
    (
        "CA",
        ["Canada", "加拿大", "Канада", "Canadá", "캐나다", "カナダ"],
    ),
    (
        "CH",
        [
            "Switzerland",
            "瑞士",
            "Швейцария",
            "Suíça",
            "스위스",
            "スイス",
        ],
    ),
    ("CL", ["Chile", "智利", "Чили", "Chile", "칠레", "チリ"]),
    ("CN", ["China", "中国", "Китай", "China", "중국", "中国"]),
    (
        "CO",
        [
            "Colombia",
            "哥伦比亚",
            "Колумбия",
            "Colômbia",
            "콜롬비아",
            "コロンビア",
        ],
    ),
    (
        "CZ",
        ["Czechia", "捷克", "Чехия", "Tchéquia", "체코", "チェコ"],
    ),
    (
        "DE",
        ["Germany", "德国", "Германия", "Alemanha", "독일", "ドイツ"],
    ),
    (
        "DK",
        [
            "Denmark",
            "丹麦",
            "Дания",
            "Dinamarca",
            "덴마크",
            "デンマーク",
        ],
    ),
    (
        "ES",
        [
            "Spain",
            "西班牙",
            "Испания",
            "Espanha",
            "스페인",
            "スペイン",
        ],
    ),
    (
        "FI",
        [
            "Finland",
            "芬兰",
            "Финляндия",
            "Finlândia",
            "핀란드",
            "フィンランド",
        ],
    ),
    (
        "FR",
        ["France", "法国", "Франция", "França", "프랑스", "フランス"],
    ),
    (
        "GB",
        [
            "United Kingdom",
            "英国",
            "Великобритания",
            "Reino Unido",
            "영국",
            "イギリス",
        ],
    ),
    (
        "GR",
        ["Greece", "希腊", "Греция", "Grécia", "그리스", "ギリシャ"],
    ),
    (
        "HK",
        [
            "Hong Kong",
            "中国香港",
            "Гонконг",
            "Hong Kong",
            "홍콩",
            "香港",
        ],
    ),
    (
        "HU",
        [
            "Hungary",
            "匈牙利",
            "Венгрия",
            "Hungria",
            "헝가리",
            "ハンガリー",
        ],
    ),
    (
        "ID",
        [
            "Indonesia",
            "印度尼西亚",
            "Индонезия",
            "Indonésia",
            "인도네시아",
            "インドネシア",
        ],
    ),
    (
        "IE",
        [
            "Ireland",
            "爱尔兰",
            "Ирландия",
            "Irlanda",
            "아일랜드",
            "アイルランド",
        ],
    ),
    (
        "IL",
        [
            "Israel",
            "以色列",
            "Израиль",
            "Israel",
            "이스라엘",
            "イスラエル",
        ],
    ),
    ("IN", ["India", "印度", "Индия", "Índia", "인도", "インド"]),
    (
        "IT",
        [
            "Italy",
            "意大利",
            "Италия",
            "Itália",
            "이탈리아",
            "イタリア",
        ],
    ),
    ("JP", ["Japan", "日本", "Япония", "Japão", "일본", "日本"]),
    (
        "KR",
        [
            "South Korea",
            "韩国",
            "Республика Корея",
            "Coreia do Sul",
            "대한민국",
            "韓国",
        ],
    ),
    (
        "MX",
        [
            "Mexico",
            "墨西哥",
            "Мексика",
            "México",
            "멕시코",
            "メキシコ",
        ],
    ),
    (
        "MY",
        [
            "Malaysia",
            "马来西亚",
            "Малайзия",
            "Malásia",
            "말레이시아",
            "マレーシア",
        ],
    ),
    (
        "NL",
        [
            "Netherlands",
            "荷兰",
            "Нидерланды",
            "Países Baixos",
            "네덜란드",
            "オランダ",
        ],
    ),
    (
        "NO",
        [
            "Norway",
            "挪威",
            "Норвегия",
            "Noruega",
            "노르웨이",
            "ノルウェー",
        ],
    ),
    (
        "NZ",
        [
            "New Zealand",
            "新西兰",
            "Новая Зеландия",
            "Nova Zelândia",
            "뉴질랜드",
            "ニュージーランド",
        ],
    ),
    ("PE", ["Peru", "秘鲁", "Перу", "Peru", "페루", "ペルー"]),
    (
        "PH",
        [
            "Philippines",
            "菲律宾",
            "Филиппины",
            "Filipinas",
            "필리핀",
            "フィリピン",
        ],
    ),
    (
        "PL",
        [
            "Poland",
            "波兰",
            "Польша",
            "Polônia",
            "폴란드",
            "ポーランド",
        ],
    ),
    (
        "PT",
        [
            "Portugal",
            "葡萄牙",
            "Португалия",
            "Portugal",
            "포르투갈",
            "ポルトガル",
        ],
    ),
    (
        "RO",
        [
            "Romania",
            "罗马尼亚",
            "Румыния",
            "Romênia",
            "루마니아",
            "ルーマニア",
        ],
    ),
    (
        "RU",
        ["Russia", "俄罗斯", "Россия", "Rússia", "러시아", "ロシア"],
    ),
    (
        "SE",
        [
            "Sweden",
            "瑞典",
            "Швеция",
            "Suécia",
            "스웨덴",
            "スウェーデン",
        ],
    ),
    (
        "SG",
        [
            "Singapore",
            "新加坡",
            "Сингапур",
            "Singapura",
            "싱가포르",
            "シンガポール",
        ],
    ),
    (
        "TH",
        ["Thailand", "泰国", "Таиланд", "Tailândia", "태국", "タイ"],
    ),
    (
        "TR",
        [
            "Türkiye",
            "土耳其",
            "Турция",
            "Turquia",
            "튀르키예",
            "トルコ",
        ],
    ),
    (
        "TW",
        ["Taiwan", "中国台湾", "Тайвань", "Taiwan", "대만", "台湾"],
    ),
    (
        "UA",
        [
            "Ukraine",
            "乌克兰",
            "Украина",
            "Ucrânia",
            "우크라이나",
            "ウクライナ",
        ],
    ),
    (
        "US",
        [
            "United States",
            "美国",
            "США",
            "Estados Unidos",
            "미국",
            "アメリカ合衆国",
        ],
    ),
    (
        "VN",
        ["Vietnam", "越南", "Вьетнам", "Vietnã", "베트남", "ベトナム"],
    ),
    (
        "ZA",
        [
            "South Africa",
            "南非",
            "ЮАР",
            "África do Sul",
            "남아프리카 공화국",
            "南アフリカ",
        ],
    ),
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locales_format_placeholders_and_categories() {
        let en = english();
        let zh = chinese();

        assert_eq!(en.t("radio_name"), "Radio");
        assert_eq!(zh.t("radio_name"), "电台");
        assert_eq!(
            en.t_msg(&RadioMessage::key("station_count").with("count", 1234i64)),
            "1,234 stations"
        );
        assert_eq!(
            zh.t_msg(&RadioMessage::key("station_count").with("count", 1234i64)),
            "1,234 个电台"
        );
        assert_eq!(zh.country("US", "United States"), "美国");
        assert_eq!(zh.language("japanese"), "日语");
        assert_eq!(zh.genre("Jazz"), "爵士");
        assert_eq!(en.percent(65), "65%");
    }
}
