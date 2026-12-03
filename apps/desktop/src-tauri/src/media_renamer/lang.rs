//! tinyMediaManager's `LanguageUtils.parseLanguageFromString`: finds a
//! language at the end of a string (a MediaInfo `Language` value or a file
//! name such as `movie.spanish.srt`) and returns its ISO 639-2/T code.
//!
//! tmm builds its key table from Java's locale data (ISO 639-1/2 codes,
//! language names in every locale and every language tag Java knows). This
//! table carries the ISO codes, the English and Spanish names (the two
//! locales Palantir runs with), native names, the 3-letter English
//! abbreviations tmm adds (`Ger`, `Fre`, ...) and `ll-RR` language tags.

use std::collections::HashMap;
use std::sync::LazyLock;

/// `639-1|639-2/T|639-2/B|English|Spanish|native`.
const TABLE: &str = "\
aa|aar|aar|Afar|afar|Afaraf
ab|abk|abk|Abkhazian|abjasio|аҧсуа
ae|ave|ave|Avestan|avéstico|avesta
af|afr|afr|Afrikaans|afrikáans|Afrikaans
ak|aka|aka|Akan|akan|Akan
am|amh|amh|Amharic|amárico|አማርኛ
an|arg|arg|Aragonese|aragonés|aragonés
ar|ara|ara|Arabic|árabe|العربية
as|asm|asm|Assamese|asamés|অসমীয়া
av|ava|ava|Avaric|avar|авар
ay|aym|aym|Aymara|aimara|aymar
az|aze|aze|Azerbaijani|azerbaiyano|azərbaycan
ba|bak|bak|Bashkir|baskir|башҡорт
be|bel|bel|Belarusian|bielorruso|беларуская
bg|bul|bul|Bulgarian|búlgaro|български
bh|bih|bih|Bihari|bihari|भोजपुरी
bi|bis|bis|Bislama|bislama|Bislama
bm|bam|bam|Bambara|bambara|bamanakan
bn|ben|ben|Bengali|bengalí|বাংলা
bo|bod|tib|Tibetan|tibetano|བོད་སྐད་
br|bre|bre|Breton|bretón|brezhoneg
bs|bos|bos|Bosnian|bosnio|bosanski
ca|cat|cat|Catalan|catalán|català
ce|che|che|Chechen|checheno|нохчийн
ch|cha|cha|Chamorro|chamorro|Chamoru
co|cos|cos|Corsican|corso|corsu
cr|cre|cre|Cree|cree|ᓀᐦᐃᔭᐍᐏᐣ
cs|ces|cze|Czech|checo|čeština
cu|chu|chu|Church Slavic|eslavo eclesiástico|ѩзыкъ словѣньскъ
cv|chv|chv|Chuvash|chuvasio|чӑваш
cy|cym|wel|Welsh|galés|Cymraeg
da|dan|dan|Danish|danés|dansk
de|deu|ger|German|alemán|Deutsch
dv|div|div|Divehi|divehi|ދިވެހި
dz|dzo|dzo|Dzongkha|dzongkha|རྫོང་ཁ
ee|ewe|ewe|Ewe|ewé|Eʋegbe
el|ell|gre|Greek|griego|Ελληνικά
en|eng|eng|English|inglés|English
eo|epo|epo|Esperanto|esperanto|esperanto
es|spa|spa|Spanish|español|español
et|est|est|Estonian|estonio|eesti
eu|eus|baq|Basque|euskera|euskara
fa|fas|per|Persian|persa|فارسی
ff|ful|ful|Fulah|fula|Pulaar
fi|fin|fin|Finnish|finés|suomi
fj|fij|fij|Fijian|fiyiano|vosa Vakaviti
fo|fao|fao|Faroese|feroés|føroyskt
fr|fra|fre|French|francés|français
fy|fry|fry|Western Frisian|frisón occidental|Frysk
ga|gle|gle|Irish|irlandés|Gaeilge
gd|gla|gla|Scottish Gaelic|gaélico escocés|Gàidhlig
gl|glg|glg|Galician|gallego|galego
gn|grn|grn|Guarani|guaraní|avañe'ẽ
gu|guj|guj|Gujarati|guyaratí|ગુજરાતી
gv|glv|glv|Manx|manés|Gaelg
ha|hau|hau|Hausa|hausa|Hausa
he|heb|heb|Hebrew|hebreo|עברית
hi|hin|hin|Hindi|hindi|हिन्दी
ho|hmo|hmo|Hiri Motu|hiri motu|Hiri Motu
hr|hrv|hrv|Croatian|croata|hrvatski
ht|hat|hat|Haitian|criollo haitiano|Kreyòl ayisyen
hu|hun|hun|Hungarian|húngaro|magyar
hy|hye|arm|Armenian|armenio|հայերեն
hz|her|her|Herero|herero|Otjiherero
ia|ina|ina|Interlingua|interlingua|interlingua
id|ind|ind|Indonesian|indonesio|Indonesia
ie|ile|ile|Interlingue|interlingue|Interlingue
ig|ibo|ibo|Igbo|igbo|Igbo
ii|iii|iii|Sichuan Yi|yi de Sichuán|ꆈꌠꉙ
ik|ipk|ipk|Inupiaq|inupiaq|Iñupiaq
io|ido|ido|Ido|ido|Ido
is|isl|ice|Icelandic|islandés|íslenska
it|ita|ita|Italian|italiano|italiano
iu|iku|iku|Inuktitut|inuktitut|ᐃᓄᒃᑎᑐᑦ
ja|jpn|jpn|Japanese|japonés|日本語
jv|jav|jav|Javanese|javanés|Jawa
ka|kat|geo|Georgian|georgiano|ქართული
kg|kon|kon|Kongo|kongo|Kikongo
ki|kik|kik|Kikuyu|kikuyu|Gikuyu
kj|kua|kua|Kuanyama|kuanyama|Kuanyama
kk|kaz|kaz|Kazakh|kazajo|қазақ тілі
kl|kal|kal|Kalaallisut|groenlandés|kalaallisut
km|khm|khm|Khmer|jemer|ខ្មែរ
kn|kan|kan|Kannada|canarés|ಕನ್ನಡ
ko|kor|kor|Korean|coreano|한국어
kr|kau|kau|Kanuri|kanuri|Kanuri
ks|kas|kas|Kashmiri|cachemir|کٲشُر
ku|kur|kur|Kurdish|kurdo|kurdî
kv|kom|kom|Komi|komi|коми
kw|cor|cor|Cornish|córnico|kernewek
ky|kir|kir|Kyrgyz|kirguís|кыргызча
la|lat|lat|Latin|latín|latine
lb|ltz|ltz|Luxembourgish|luxemburgués|Lëtzebuergesch
lg|lug|lug|Ganda|ganda|Luganda
li|lim|lim|Limburgish|limburgués|Limburgs
ln|lin|lin|Lingala|lingala|lingála
lo|lao|lao|Lao|lao|ລາວ
lt|lit|lit|Lithuanian|lituano|lietuvių
lu|lub|lub|Luba-Katanga|luba-katanga|Tshiluba
lv|lav|lav|Latvian|letón|latviešu
mg|mlg|mlg|Malagasy|malgache|Malagasy
mh|mah|mah|Marshallese|marshalés|Kajin M̧ajeļ
mi|mri|mao|Maori|maorí|Māori
mk|mkd|mac|Macedonian|macedonio|македонски
ml|mal|mal|Malayalam|malayálam|മലയാളം
mn|mon|mon|Mongolian|mongol|монгол
mr|mar|mar|Marathi|maratí|मराठी
ms|msa|may|Malay|malayo|Melayu
mt|mlt|mlt|Maltese|maltés|Malti
my|mya|bur|Burmese|birmano|မြန်မာ
na|nau|nau|Nauru|nauruano|Dorerin Naoero
nb|nob|nob|Norwegian Bokmål|noruego bokmal|norsk bokmål
nd|nde|nde|North Ndebele|ndebele septentrional|isiNdebele
ne|nep|nep|Nepali|nepalí|नेपाली
ng|ndo|ndo|Ndonga|ndonga|Owambo
nl|nld|dut|Dutch|neerlandés|Nederlands
nn|nno|nno|Norwegian Nynorsk|noruego nynorsk|norsk nynorsk
no|nor|nor|Norwegian|noruego|norsk
nr|nbl|nbl|South Ndebele|ndebele meridional|isiNdebele
nv|nav|nav|Navajo|navajo|Diné bizaad
ny|nya|nya|Nyanja|nyanja|chiCheŵa
oc|oci|oci|Occitan|occitano|occitan
oj|oji|oji|Ojibwa|ojibwa|ᐊᓂᔑᓈᐯᒧᐎᓐ
om|orm|orm|Oromo|oromo|Oromoo
or|ori|ori|Odia|oriya|ଓଡ଼ିଆ
os|oss|oss|Ossetic|osético|ирон
pa|pan|pan|Punjabi|panyabí|ਪੰਜਾਬੀ
pi|pli|pli|Pali|pali|पाऴि
pl|pol|pol|Polish|polaco|polski
ps|pus|pus|Pashto|pastún|پښتو
pt|por|por|Portuguese|portugués|português
qu|que|que|Quechua|quechua|Runasimi
rm|roh|roh|Romansh|romanche|rumantsch
rn|run|run|Rundi|kirundi|Ikirundi
ro|ron|rum|Romanian|rumano|română
ru|rus|rus|Russian|ruso|русский
rw|kin|kin|Kinyarwanda|kinyarwanda|Kinyarwanda
sa|san|san|Sanskrit|sánscrito|संस्कृत भाषा
sc|srd|srd|Sardinian|sardo|sardu
sd|snd|snd|Sindhi|sindi|سنڌي
se|sme|sme|Northern Sami|sami septentrional|davvisámegiella
sg|sag|sag|Sango|sango|Sängö
si|sin|sin|Sinhala|cingalés|සිංහල
sk|slk|slo|Slovak|eslovaco|slovenčina
sl|slv|slv|Slovenian|esloveno|slovenščina
sm|smo|smo|Samoan|samoano|Gagana Samoa
sn|sna|sna|Shona|shona|chiShona
so|som|som|Somali|somalí|Soomaali
sq|sqi|alb|Albanian|albanés|shqip
sr|srp|srp|Serbian|serbio|српски
ss|ssw|ssw|Swati|suazi|SiSwati
st|sot|sot|Southern Sotho|sotho meridional|Sesotho
su|sun|sun|Sundanese|sundanés|Basa Sunda
sv|swe|swe|Swedish|sueco|svenska
sw|swa|swa|Swahili|suajili|Kiswahili
ta|tam|tam|Tamil|tamil|தமிழ்
te|tel|tel|Telugu|telugu|తెలుగు
tg|tgk|tgk|Tajik|tayiko|тоҷикӣ
th|tha|tha|Thai|tailandés|ไทย
ti|tir|tir|Tigrinya|tigriña|ትግርኛ
tk|tuk|tuk|Turkmen|turcomano|türkmen dili
tl|tgl|tgl|Tagalog|tagalo|Tagalog
tn|tsn|tsn|Tswana|setsuana|Setswana
to|ton|ton|Tongan|tongano|lea fakatonga
tr|tur|tur|Turkish|turco|Türkçe
ts|tso|tso|Tsonga|tsonga|Xitsonga
tt|tat|tat|Tatar|tártaro|татар
tw|twi|twi|Twi|twi|Twi
ty|tah|tah|Tahitian|tahitiano|Reo Tahiti
ug|uig|uig|Uyghur|uigur|ئۇيغۇرچە
uk|ukr|ukr|Ukrainian|ucraniano|українська
ur|urd|urd|Urdu|urdu|اردو
uz|uzb|uzb|Uzbek|uzbeko|o‘zbek
ve|ven|ven|Venda|venda|Tshivenḓa
vi|vie|vie|Vietnamese|vietnamita|Tiếng Việt
vo|vol|vol|Volapük|volapük|Volapük
wa|wln|wln|Walloon|valón|walon
wo|wol|wol|Wolof|wólof|Wolof
xh|xho|xho|Xhosa|xhosa|isiXhosa
yi|yid|yid|Yiddish|yidis|ייִדיש
yo|yor|yor|Yoruba|yoruba|Èdè Yorùbá
za|zha|zha|Zhuang|zhuang|Saɯ cueŋƅ
zh|zho|chi|Chinese|chino|中文
zu|zul|zul|Zulu|zulú|isiZulu";

/// Lower-cased key → ISO 639-2/T code.
static KEYS: LazyLock<HashMap<String, &'static str>> = LazyLock::new(|| {
    let mut iso: HashMap<String, &'static str> = HashMap::new();
    let mut names: Vec<(String, &'static str)> = Vec::new();
    for line in TABLE.lines() {
        let f: Vec<&'static str> = line.split('|').collect();
        let (one, t, b, en, es, native) = (f[0], f[1], f[2], f[3], f[4], f[5]);
        // ISO codes have priority
        iso.insert(t.to_string(), t);
        iso.insert(b.to_string(), t);
        iso.insert(one.to_string(), t);
        names.push((en.to_lowercase(), t));
        names.push((es.to_lowercase(), t));
        names.push((native.to_lowercase(), t));
        if en.chars().count() >= 3 {
            names.push((en.chars().take(3).collect::<String>().to_lowercase(), t));
        }
    }
    // extra names Java knows in other locales and common release tags
    for (k, t) in [
        ("castellano", "spa"),
        ("latino", "spa"),
        ("deutsch", "deu"),
        ("francais", "fra"),
        ("japones", "jpn"),
        ("ingles", "eng"),
        ("espanol", "spa"),
        ("frances", "fra"),
        ("aleman", "deu"),
        ("portugues", "por"),
        ("catala", "cat"),
        ("catalan", "cat"),
        ("euskera", "eus"),
    ] {
        names.push((k.to_string(), t));
    }
    let mut map = iso;
    for (k, t) in names {
        map.entry(k).or_insert(t);
    }
    // special languages tmm adds
    map.insert("zxx".into(), "zxx");
    map.insert("pob".into(), "pob");
    map.insert("pt-br".into(), "pob");
    map
});

/// ISO 639-1 → 639-2/T, for `ll-RR` language tags.
static TWO_LETTER: LazyLock<HashMap<&'static str, &'static str>> = LazyLock::new(|| {
    TABLE
        .lines()
        .map(|l| {
            let mut f = l.split('|');
            (f.next().unwrap_or(""), f.next().unwrap_or(""))
        })
        .collect()
});

fn lookup(key: &str) -> Option<&'static str> {
    if let Some(t) = KEYS.get(key) {
        return Some(t);
    }
    // language tags from Java's available locales (`es-419`, `en-us`, ...)
    let (lang, region) = key.split_once('-')?;
    let valid_region = (region.len() == 2 && region.chars().all(|c| c.is_ascii_alphabetic()))
        || (region.len() == 3 && region.chars().all(|c| c.is_ascii_digit()))
        || (region.len() == 4 && region.chars().all(|c| c.is_ascii_alphabetic()));
    if valid_region {
        TWO_LETTER.get(lang).copied()
    } else {
        None
    }
}

fn is_delimiter(c: char) -> bool {
    matches!(c, ' ' | '_' | '.' | '-')
}

/// `LanguageUtils.parseLanguageFromString`: ISO 639-2/T code or "".
pub fn parse_language_from_string(input: &str) -> String {
    if input.trim().is_empty() {
        return String::new();
    }
    // remove "Part II" (II is a valid ISO code)
    let re = regex::Regex::new(r"(?i)Part [Ii]+").expect("regex");
    let s = re.replace_all(input, "");
    let s = s
        .split('/')
        .find(|p| !p.is_empty())
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if s.is_empty() {
        return String::new();
    }
    // the longest key that is either the whole string or follows a delimiter
    let mut candidates: Vec<&str> = vec![s.as_str()];
    for (i, c) in s.char_indices() {
        if is_delimiter(c) {
            let rest = &s[i + c.len_utf8()..];
            if !rest.is_empty() && !rest.starts_with(is_delimiter) {
                candidates.push(rest);
            }
        }
    }
    candidates.sort_by_key(|c| std::cmp::Reverse(c.len()));
    for c in candidates {
        if let Some(t) = lookup(c) {
            return t.to_string();
        }
    }
    String::new()
}

#[cfg(test)]
mod tests {
    use super::parse_language_from_string as p;

    #[test]
    fn mediainfo_values() {
        assert_eq!(p("es"), "spa");
        assert_eq!(p("en"), "eng");
        assert_eq!(p("es-419"), "spa");
        assert_eq!(p("ja"), "jpn");
        assert_eq!(p("fr"), "fra");
        assert_eq!(p("de / de"), "deu");
        assert_eq!(p("ger"), "deu");
        assert_eq!(p("Spanish"), "spa");
        assert_eq!(p("pt-BR"), "pob");
        assert_eq!(p("und"), "");
        assert_eq!(p(""), "");
    }

    #[test]
    fn file_names() {
        assert_eq!(p("movie.title.2020.es"), "spa");
        assert_eq!(p("movie title spanish"), "spa");
        assert_eq!(p("movie.eng"), "eng");
        assert_eq!(p("movie part ii"), "");
        assert_eq!(p("movie.title"), "");
    }
}
