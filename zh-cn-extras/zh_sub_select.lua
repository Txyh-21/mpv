--[[
智能简体中文字幕优先选择脚本 (zh_sub_select.lua)
设计目标：不只依赖文件名或语言标签里的 zh/cn，而是综合识别：
1. 外挂文本字幕的真实文本内容与编码（自动识别 UTF-8 / UTF-16LE / UTF-16BE / GB2312-GBK），
   通过严格互斥的简/繁高频字表 + 假名/谚文检测，准确区分简体中文、简日/简英双语、繁体中文、日语、英语等；
2. 字幕格式/编码器优先级（优先文本特效字幕 ASS/SSA > SRT > VTT/mov_text > 图形字幕 PGS/VobSub）；
3. 内封文本字幕在无明确简繁标识时，实时检测已解码字幕文本（sub-lines / sub-text），
   若发现当前内封轨道实为繁体或非中文且存在其他候选轨，则自动切到真正的简体中文轨道；
4. 尊重用户手动切轨，用户手动切换字幕后不再干预当前文件。
]]

local mp = require "mp"
local msg = require "mp.msg"

-- 严格仅出现在简体中文中的高频字（排除简繁同形字，并标记日语常用新字体避免将纯日语字幕误判为简中）
local SC_PURE_SET = {}
do
    local strictly_sc = {
        "这", "个", "们", "说", "为", "时", "对", "没", "还", "从",
        "现", "样", "经", "过", "发", "开", "关", "问", "题", "点",
        "长", "进", "动", "让", "给", "听", "见", "觉", "应", "该",
        "际", "视", "话", "请", "谢", "欢", "乐", "难", "备", "处",
        "头", "习", "写", "认", "识", "记", "录", "证", "体", "验",
        "选", "择", "变", "东", "车", "门", "间", "无", "爱", "亲",
        "华", "语", "译", "简", "仅", "虽", "错", "钱", "机", "场",
        "飞", "网", "络", "风", "鱼", "鸟", "码", "页", "级", "组",
        "结", "构", "响", "剧", "节", "约", "护", "胜", "负", "败",
        "损", "坏", "杀", "伤", "梦", "离", "队", "员", "业", "术",
        "济", "统", "闻", "规", "则", "么", "吗", "谁", "帮", "确",
        "愿", "担", "惊", "讶", "厉", "脏", "穷", "贵", "误", "遗",
        "忧", "犹", "赶", "毕", "讨", "厌", "懒", "迟", "换", "抢",
        "骗", "骂", "拣", "买", "卖", "马", "龙", "丽", "岁", "号",
        "线", "总", "单", "双", "两", "齐", "药", "卫", "归", "属",
        "联", "艺", "历", "众", "评", "论", "报", "导", "标", "频",
        "须", "兴", "奋", "张", "杂", "弃", "继", "续", "终", "来",
        "会", "学", "实", "电", "气", "国", "图", "画", "声", "戏",
        "医", "战", "团", "专", "观", "传", "断", "绝", "紧", "争",
    }
    -- 仅用于区分日语新字体与纯简体中文的互斥子集（日语常用汉字表不含这些简写）
    local jp_shared = {
        ["来"]=true, ["会"]=true, ["学"]=true, ["实"]=true, ["电"]=true,
        ["气"]=true, ["国"]=true, ["图"]=true, ["画"]=true, ["声"]=true,
        ["戏"]=true, ["医"]=true, ["战"]=true, ["团"]=true, ["专"]=true,
        ["观"]=true, ["传"]=true, ["断"]=true, ["绝"]=true, ["买"]=true,
        ["卖"]=true, ["马"]=true, ["龙"]=true, ["丽"]=true, ["岁"]=true,
        ["号"]=true, ["线"]=true, ["总"]=true, ["单"]=true, ["双"]=true,
        ["两"]=true, ["齐"]=true, ["药"]=true, ["卫"]=true, ["归"]=true,
        ["属"]=true, ["联"]=true, ["艺"]=true, ["历"]=true, ["众"]=true,
        ["评"]=true, ["论"]=true, ["报"]=true, ["导"]=true, ["标"]=true,
        ["频"]=true, ["须"]=true, ["兴"]=true, ["奋"]=true, ["紧"]=true,
        ["张"]=true, ["杂"]=true, ["弃"]=true, ["继"]=true, ["续"]=true,
        ["终"]=true, ["争"]=true, ["点"]=true, ["发"]=true, ["体"]=true,
        ["变"]=true, ["觉"]=true, ["乐"]=true, ["处"]=true, ["证"]=true,
        ["验"]=true, ["择"]=true, ["译"]=true, ["仅"]=true, ["钱"]=true,
        ["辞"]=true, ["装"]=true, ["数"]=true, ["条"]=true, ["残"]=true,
    }
    for _, ch in ipairs(strictly_sc) do
        SC_PURE_SET[ch] = jp_shared[ch] and 1 or 2 -- 2 = 纯中文简体独有，1 = 简体/日文共享
    end
end

-- 严格仅出现在繁体中文中的高频字
local TC_ONLY_SET = {}
do
    local strictly_tc = {
        "這", "個", "們", "說", "為", "時", "對", "沒", "還", "從",
        "現", "樣", "經", "過", "發", "開", "關", "問", "題", "點",
        "長", "進", "動", "讓", "給", "聽", "見", "覺", "應", "該",
        "際", "視", "話", "請", "謝", "歡", "樂", "難", "備", "處",
        "頭", "習", "寫", "認", "識", "記", "錄", "證", "體", "驗",
        "選", "擇", "變", "東", "車", "門", "間", "無", "愛", "親",
        "華", "語", "譯", "簡", "僅", "雖", "錯", "錢", "機", "場",
        "飛", "網", "絡", "風", "魚", "鳥", "碼", "頁", "級", "組",
        "結", "構", "響", "劇", "節", "約", "護", "勝", "負", "敗",
        "損", "壞", "殺", "傷", "夢", "離", "隊", "員", "業", "術",
        "濟", "統", "聞", "規", "則", "麼", "嗎", "誰", "幫", "確",
        "願", "擔", "驚", "訝", "厲", "髒", "窮", "貴", "誤", "遺",
        "憂", "猶", "趕", "畢", "討", "厭", "懶", "遲", "換", "搶",
        "騙", "罵", "揀", "買", "賣", "馬", "龍", "麗", "歲", "號",
        "線", "總", "單", "雙", "兩", "齊", "藥", "衛", "歸", "屬",
        "聯", "藝", "歷", "眾", "評", "論", "報", "導", "標", "頻",
        "須", "興", "奮", "張", "雜", "棄", "繼", "續", "終", "來",
        "會", "學", "實", "電", "氣", "國", "圖", "畫", "聲", "戲",
        "醫", "戰", "團", "專", "觀", "傳", "斷", "絕", "緊", "爭",
    }
    for _, ch in ipairs(strictly_tc) do
        TC_ONLY_SET[ch] = true
    end
end

local TEXT_CODECS = {
    ass = 40,
    ssa = 38,
    subrip = 30,
    srt = 30,
    webvtt = 26,
    mov_text = 24,
    text = 20,
    utf8 = 20,
    microdvd = 18,
    jacosub = 16,
    sami = 16,
    lrc = 14,
}

local BITMAP_CODECS = {
    hdmv_pgs_subtitle = true,
    dvd_subtitle = true,
    dvb_subtitle = true,
    xsub = true,
}

local function encode_utf8(cp)
    if cp < 0x80 then
        return string.char(cp)
    elseif cp < 0x800 then
        return string.char(
            0xC0 + math.floor(cp / 0x40),
            0x80 + (cp % 0x40)
        )
    elseif cp < 0x10000 then
        return string.char(
            0xE0 + math.floor(cp / 0x1000),
            0x80 + (math.floor(cp / 0x40) % 0x40),
            0x80 + (cp % 0x40)
        )
    else
        return string.char(
            0xF0 + math.floor(cp / 0x40000),
            0x80 + (math.floor(cp / 0x1000) % 0x40),
            0x80 + (math.floor(cp / 0x40) % 0x40),
            0x80 + (cp % 0x40)
        )
    end
end

local function decode_utf16(raw, little_endian)
    local out = {}
    local i = 3 -- skip 2-byte BOM
    local len = #raw
    while i + 1 <= len do
        local b1, b2 = raw:byte(i, i + 1)
        local u = little_endian and (b1 + b2 * 256) or (b1 * 256 + b2)
        if u >= 0xD800 and u <= 0xDBFF and i + 3 <= len then
            local b3, b4 = raw:byte(i + 2, i + 3)
            local u2 = little_endian and (b3 + b4 * 256) or (b3 * 256 + b4)
            if u2 >= 0xDC00 and u2 <= 0xDFFF then
                local cp = 0x10000 + (u - 0xD800) * 0x400 + (u2 - 0xDC00)
                out[#out + 1] = encode_utf8(cp)
                i = i + 4
            else
                i = i + 2
            end
        else
            out[#out + 1] = encode_utf8(u)
            i = i + 2
        end
    end
    return table.concat(out)
end

-- 检查是否为有效的 UTF-8 文本，若无效则检测是否为 GB2312/GBK（常见简体中文旧字幕编码）
local function detect_gbk_simplified(raw)
    local i = 1
    local len = #raw
    local invalid_utf8 = 0
    local valid_utf8_3byte = 0
    local gb2312_pairs = 0
    local big5_only_pairs = 0

    while i <= len do
        local b = raw:byte(i)
        if b < 0x80 then
            i = i + 1
        elseif b >= 0xE4 and b <= 0xE9 and i + 2 <= len then
            local b2, b3 = raw:byte(i + 1, i + 2)
            if b2 >= 0x80 and b2 <= 0xBF and b3 >= 0x80 and b3 <= 0xBF then
                valid_utf8_3byte = valid_utf8_3byte + 1
                i = i + 3
            else
                invalid_utf8 = invalid_utf8 + 1
                i = i + 1
            end
        elseif b >= 0xC2 and b <= 0xDF and i + 1 <= len then
            local b2 = raw:byte(i + 1)
            if b2 >= 0x80 and b2 <= 0xBF then
                i = i + 2
            else
                invalid_utf8 = invalid_utf8 + 1
                i = i + 1
            end
        else
            invalid_utf8 = invalid_utf8 + 1
            i = i + 1
        end
    end

    if invalid_utf8 == 0 or valid_utf8_3byte > invalid_utf8 * 2 then
        return nil -- 属于 UTF-8
    end

    -- 非 UTF-8，按双字节扫描 GB2312 简体区 (0xB0-0xD7, 0xA1-0xFE) vs Big5 常见区
    i = 1
    while i <= len do
        local b1 = raw:byte(i)
        if b1 < 0x80 then
            i = i + 1
        elseif i + 1 <= len then
            local b2 = raw:byte(i + 1)
            if b1 >= 0xB0 and b1 <= 0xD7 and b2 >= 0xA1 and b2 <= 0xFE then
                gb2312_pairs = gb2312_pairs + 1
            elseif b1 >= 0xA4 and b1 <= 0xC6 and ((b2 >= 0x40 and b2 <= 0x7E) or (b2 >= 0xA1 and b2 <= 0xFE)) then
                if b2 <= 0x7E then
                    big5_only_pairs = big5_only_pairs + 1
                end
            end
            i = i + 2
        else
            break
        end
    end

    if gb2312_pairs >= 15 and gb2312_pairs > big5_only_pairs * 2 then
        return "simplified"
    elseif big5_only_pairs >= 15 and big5_only_pairs > gb2312_pairs then
        return "traditional"
    end
    return "non_utf8_unknown"
end

local function strip_subtitle_markup(text)
    -- 若为 ASS/SSA，优先提取 Dialogue: 后的正文
    if text:find("%[Events%]") or text:find("\nDialogue:") or text:find("^Dialogue:") then
        local dialogues = {}
        for line in text:gmatch("[^\r\n]+") do
            local body = line:match("^Dialogue:[^,]*,[^,]*,[^,]*,[^,]*,[^,]*,[^,]*,[^,]*,[^,]*,[^,]*,(.*)$")
            if body then
                body = body:gsub("{.-}", ""):gsub("\\[Nn]", " ")
                dialogues[#dialogues + 1] = body
            end
        end
        if #dialogues > 0 then
            return table.concat(dialogues, "\n")
        end
    end

    -- SRT / VTT / 普通文本：去掉时间轴、HTML/ASS 标签
    text = text:gsub("{.-}", "")
    text = text:gsub("<[^>]->", "")
    text = text:gsub("%d%d:%d%d:%d%d[,.]%d%d%d%s*%-%->%s*%d%d:%d%d:%d%d[,.]%d%d%d", "")
    return text
end

-- 核心：分析 UTF-8 文本的语言与简繁归属
local function classify_utf8_text(text)
    if not text or text == "" then
        return "unknown", 0
    end

    local cjk_count = 0
    local kana_count = 0
    local hangul_count = 0
    local latin_count = 0
    local sc_pure_zh = 0
    local sc_total = 0
    local tc_total = 0

    local i = 1
    local len = #text
    while i <= len do
        local b1 = text:byte(i)
        if b1 < 0x80 then
            if (b1 >= 65 and b1 <= 90) or (b1 >= 97 and b1 <= 122) then
                latin_count = latin_count + 1
            end
            i = i + 1
        elseif b1 >= 0xE0 and b1 <= 0xEF and i + 2 <= len then
            local b2, b3 = text:byte(i + 1, i + 2)
            local cp = (b1 - 0xE0) * 4096 + (b2 - 0x80) * 64 + (b3 - 0x80)
            if cp >= 0x4E00 and cp <= 0x9FFF then
                cjk_count = cjk_count + 1
                local ch = text:sub(i, i + 2)
                local sc_kind = SC_PURE_SET[ch]
                if sc_kind then
                    sc_total = sc_total + 1
                    if sc_kind == 2 then
                        sc_pure_zh = sc_pure_zh + 1
                    end
                elseif TC_ONLY_SET[ch] then
                    tc_total = tc_total + 1
                end
            elseif (cp >= 0x3040 and cp <= 0x309F) or (cp >= 0x30A0 and cp <= 0x30FF) then
                kana_count = kana_count + 1
            elseif cp >= 0xAC00 and cp <= 0xD7AF then
                hangul_count = hangul_count + 1
            end
            i = i + 3
        elseif b1 >= 0xC2 and b1 <= 0xDF and i + 1 <= len then
            i = i + 2
        elseif b1 >= 0xF0 and b1 <= 0xF4 and i + 3 <= len then
            i = i + 4
        else
            i = i + 1
        end
    end

    if hangul_count >= 10 and hangul_count > cjk_count * 2 then
        return "korean", hangul_count
    end

    -- 区分纯日语字幕 vs 简日/繁日双语字幕
    if kana_count >= 8 and sc_pure_zh < 2 and tc_total < 2 then
        return "japanese", kana_count
    end

    -- 简繁特征字足够明显
    if sc_pure_zh >= 2 and sc_total >= tc_total * 1.5 then
        return "simplified", sc_pure_zh * 2 + sc_total
    end
    if tc_total >= 2 and tc_total >= sc_total * 1.5 then
        return "traditional", tc_total
    end
    if sc_total >= 3 and tc_total == 0 and kana_count < cjk_count then
        return "simplified", sc_total
    end

    if cjk_count >= 10 and kana_count < cjk_count then
        return "chinese_ambiguous", cjk_count
    end

    if latin_count >= 20 and cjk_count < 3 then
        return "other", latin_count
    end

    return "unknown", 0
end

local function inspect_external_file(filepath)
    if not filepath or filepath == "" then
        return "unknown", 0
    end
    -- 仅对文本类外挂字幕读取内容（跳过 .sup/.idx/.sub 位图字幕大文件）
    local lower = filepath:lower()
    if lower:match("%.sup$") or lower:match("%.idx$") then
        return "unknown", 0
    end

    local f = io.open(filepath, "rb")
    if not f then
        return "unknown", 0
    end
    local raw = f:read(32768)
    f:close()
    if not raw or #raw < 8 then
        return "unknown", 0
    end

    -- 跳过二进制文件（例如 VobSub .sub 或带大量 NUL 的非 UTF-16 文件）
    local text
    if raw:sub(1, 3) == "\xEF\xBB\xBF" then
        text = raw:sub(4)
    elseif raw:sub(1, 2) == "\xFF\xFE" then
        text = decode_utf16(raw, true)
    elseif raw:sub(1, 2) == "\xFE\xFF" then
        text = decode_utf16(raw, false)
    else
        if raw:find("\0", 1, true) then
            return "unknown", 0
        end
        local gbk_res = detect_gbk_simplified(raw)
        if gbk_res == "simplified" or gbk_res == "traditional" then
            return gbk_res, 20
        elseif gbk_res == "non_utf8_unknown" then
            return "unknown", 0
        end
        text = raw
    end

    -- 检查 ASS 头部字体提示（作为辅助信号）
    local header_hint = nil
    if text:find("%[V4%+? Styles%]") then
        local header = text:sub(1, math.min(#text, 4096))
        if header:find("GBK") or header:find("简体") or header:find("微软雅黑") or header:find("黑体") or header:find("思源黑体 CN") then
            header_hint = "simplified"
        elseif header:find("繁體") or header:find("正黑體") or header:find("標楷體") or header:find("思源黑體 TC") then
            header_hint = "traditional"
        end
    end

    local body = strip_subtitle_markup(text)
    local kind, conf = classify_utf8_text(body)
    if (kind == "chinese_ambiguous" or kind == "unknown") and header_hint then
        return header_hint, 5
    end
    return kind, conf
end

-- 辅助元数据分类（用于无法直接读文件的内封图形字幕/初步排序，不再作为唯一依据）
local function classify_metadata(track)
    local lang = (track.lang or ""):lower()
    local title = (track.title or ""):lower()
    local combined = lang .. " " .. title

    local is_sc =
        lang == "zh-hans" or lang == "zh-cn" or lang == "zh-sg" or
        lang == "chs" or lang == "sc" or lang == "zh-chs" or
        combined:find("hans", 1, true) or
        combined:find("简体", 1, true) or combined:find("简中", 1, true) or
        combined:find("简日", 1, true) or combined:find("简英", 1, true) or
        combined:find("国语", 1, true) or combined:find("大陆", 1, true) or
        combined:find("simplified", 1, true) or
        title:match("%f[%a]chs%f[%A]") or title:match("%f[%a]sc%f[%A]") or title:match("%f[%a]gb%f[%A]")

    local is_tc =
        lang == "zh-hant" or lang == "zh-tw" or lang == "zh-hk" or lang == "zh-mo" or
        lang == "cht" or lang == "tc" or lang == "zh-cht" or
        combined:find("hant", 1, true) or
        combined:find("繁体", 1, true) or combined:find("繁體", 1, true) or
        combined:find("繁中", 1, true) or combined:find("繁日", 1, true) or
        combined:find("繁英", 1, true) or combined:find("正體", 1, true) or
        combined:find("traditional", 1, true) or
        title:match("%f[%a]cht%f[%A]") or title:match("%f[%a]tc%f[%A]") or title:match("%f[%a]big5%f[%A]")

    if is_sc and not is_tc then
        return "simplified"
    elseif is_tc and not is_sc then
        return "traditional"
    end

    local is_zh_generic =
        lang == "zh" or lang == "chi" or lang == "zho" or lang:match("^zh[-_]") or
        combined:find("chinese", 1, true) or combined:find("中文", 1, true) or
        combined:find("中字", 1, true) or combined:find("双语", 1, true) or
        combined:find("雙語", 1, true)
    if is_zh_generic then
        return "chinese_ambiguous"
    end

    if lang == "" or lang == "und" then
        return "unknown"
    end
    return "other"
end

local function is_signs_or_forced(track)
    if track.forced then
        return true
    end
    local t = (track.title or ""):lower()
    return t:find("sign", 1, true) or t:find("song", 1, true) or
           t:find("forced", 1, true) or t:find("屏幕", 1, true) or
           t:find("注释", 1, true) or t:find("歌词", 1, true)
end

local function format_score(track)
    local codec = (track.codec or ""):lower()
    if TEXT_CODECS[codec] then
        return TEXT_CODECS[codec]
    end
    if BITMAP_CODECS[codec] then
        return 5
    end
    return 10
end

local function is_text_track(track)
    local codec = (track.codec or ""):lower()
    if BITMAP_CODECS[codec] then
        return false
    end
    return TEXT_CODECS[codec] ~= nil or (track.external == true)
end

-- 当前文件状态（用于内封模糊轨道的实时内容探测）
local state = {
    active_file = nil,
    user_overrode = false,
    setting_sid = false,
    probe_candidates = {},
    probe_index = 0,
    probe_done = false,
    probe_timer = nil,
}

local function stop_probe()
    state.probe_done = true
    if state.probe_timer then
        state.probe_timer:kill()
        state.probe_timer = nil
    end
end

local function select_sid_internal(sid)
    state.setting_sid = true
    mp.set_property_number("sid", sid)
    state.setting_sid = false
end

local function evaluate_live_sub_content()
    if state.probe_done or state.user_overrode or #state.probe_candidates == 0 then
        return
    end

    local lines = mp.get_property_native("sub-lines")
    local chunks = {}
    if type(lines) == "table" and #lines > 0 then
        local limit = math.min(#lines, 40)
        for i = 1, limit do
            if lines[i] and lines[i].text and lines[i].text ~= "" then
                chunks[#chunks + 1] = lines[i].text
            end
        end
    else
        local cur_text = mp.get_property("sub-text")
        if cur_text and cur_text ~= "" then
            chunks[#chunks + 1] = cur_text
        end
    end

    if #chunks == 0 then
        return
    end

    local sample = table.concat(chunks, "\n")
    local kind, conf = classify_utf8_text(sample)
    if kind == "unknown" or kind == "chinese_ambiguous" then
        return -- 样本还不够，继续等更多台词
    end

    local cur_cand = state.probe_candidates[state.probe_index]
    msg.verbose(string.format("Embedded sub #%d live content detected: %s (conf=%d)",
        cur_cand and cur_cand.id or -1, kind, conf))

    if kind == "simplified" then
        -- 命中真正的简体中文字幕，锁定并停止探测
        stop_probe()
        return
    end

    -- 当前轨道实测为繁体或非中文：记录结果并尝试下一条候选内封文本轨
    if cur_cand then
        cur_cand.live_kind = kind
    end

    if state.probe_index < #state.probe_candidates then
        state.probe_index = state.probe_index + 1
        local next_cand = state.probe_candidates[state.probe_index]
        msg.verbose(string.format("Switching from non-SC sub to candidate #%d for content check", next_cand.id))
        select_sid_internal(next_cand.id)
    else
        -- 所有候选轨都探测完毕仍无明确简体，优先回退到繁体中文轨（若有）
        for _, cand in ipairs(state.probe_candidates) do
            if cand.live_kind == "traditional" then
                select_sid_internal(cand.id)
                break
            end
        end
        stop_probe()
    end
end

local function choose_best_subtitle()
    stop_probe()
    state.active_file = mp.get_property("path")
    state.user_overrode = false
    state.probe_candidates = {}
    state.probe_index = 0

    local tracks = mp.get_property_native("track-list") or {}
    local sub_tracks = {}
    for _, t in ipairs(tracks) do
        if t.type == "sub" then
            sub_tracks[#sub_tracks + 1] = t
        end
    end

    if #sub_tracks == 0 then
        return
    end

    local scored = {}
    local ambiguous_embedded = {}

    for _, t in ipairs(sub_tracks) do
        local content_kind, content_conf = "unknown", 0
        if t.external and t["external-filename"] then
            content_kind, content_conf = inspect_external_file(t["external-filename"])
        end

        local meta_kind = classify_metadata(t)
        local kind = content_kind ~= "unknown" and content_kind or meta_kind
        local is_content_verified = (content_kind == "simplified" or content_kind == "traditional" or
                                     content_kind == "japanese" or content_kind == "korean" or
                                     content_kind == "other")

        -- 评分层级（内容实测 > 明确元数据 > 模糊中文 > 未知；同语言层级内按字幕格式 ASS > SRT > VTT > PGS 排序）
        local score = 0
        if kind == "simplified" then
            score = is_content_verified and 1000 or 900
        elseif kind == "chinese_ambiguous" then
            score = 650
        elseif kind == "traditional" then
            score = is_content_verified and 500 or 480
        elseif kind == "unknown" then
            score = 200
        else
            score = 50
        end

        -- 格式/编码器加分（ASS/SSA > SRT > VTT > 位图 PGS/VobSub）
        score = score + format_score(t)

        -- 外挂字幕在同语言层级略微优先（通常是用户特意配的字幕）
        if t.external then
            score = score + 15
        end

        -- 避免优先选中仅屏幕字/歌词/强制字幕
        if is_signs_or_forced(t) then
            score = score - 120
        end

        local entry = {
            track = t,
            id = t.id,
            score = score,
            kind = kind,
            verified = is_content_verified,
            text_track = is_text_track(t),
        }
        scored[#scored + 1] = entry

        if not t.external and entry.text_track and (kind == "chinese_ambiguous" or kind == "unknown") and not is_signs_or_forced(t) then
            ambiguous_embedded[#ambiguous_embedded + 1] = entry
        end
    end

    table.sort(scored, function(a, b)
        if a.score ~= b.score then
            return a.score > b.score
        end
        return a.id < b.id
    end)

    local best = scored[1]
    if not best then
        return
    end

    -- 若已明确找到简体中文字幕（或最佳项得分高于非中文轨），直接切换
    if best.score >= 400 then
        local cur_sid = mp.get_property_number("sid")
        if cur_sid ~= best.id then
            select_sid_internal(best.id)
        end
    end

    -- 若尚未锁定明确简体中文，且存在多条或模糊的内封文本字幕，则开启实时解码内容探测
    if best.kind ~= "simplified" and #ambiguous_embedded >= 1 then
        -- 若仅有 1 条轨道且没有别的候选，无需切换探测
        local probe_list = {}
        for _, e in ipairs(scored) do
            if not e.track.external and e.text_track and
               (e.kind == "chinese_ambiguous" or e.kind == "unknown" or e.kind == "traditional") and
               not is_signs_or_forced(e.track) then
                probe_list[#probe_list + 1] = e
            end
        end
        if #probe_list >= 2 then
            state.probe_candidates = probe_list
            state.probe_index = 1
            state.probe_done = false
            select_sid_internal(probe_list[1].id)
            -- 最多在加载后 20 秒内完成实时探测，避免长期后台消耗
            state.probe_timer = mp.add_timeout(20, stop_probe)
            mp.add_timeout(0.25, evaluate_live_sub_content)
        end
    end
end

mp.observe_property("sid", "native", function(_, _)
    if not state.setting_sid and state.active_file then
        state.user_overrode = true
        stop_probe()
    end
end)

mp.observe_property("sub-lines", "native", function()
    if not state.probe_done then
        evaluate_live_sub_content()
    end
end)

mp.observe_property("sub-text", "string", function()
    if not state.probe_done then
        evaluate_live_sub_content()
    end
end)

mp.register_event("file-loaded", choose_best_subtitle)
mp.register_event("end-file", stop_probe)
