/*
 * Built-in embedded text subtitle exporter using mpv's linked libavformat/libavcodec.
 * Extracts a full embedded text subtitle stream into a UTF-8 ASS file so AI
 * translation and local S2T/T2S conversion can process the entire movie at once.
 */

#include <inttypes.h>
#include <stdio.h>
#include <string.h>

#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/avutil.h>

#include "common/msg.h"
#include "osdep/io.h"
#include "player/core.h"
#include "player/sub_export.h"

static void format_ass_time(int64_t ms, char *buf, size_t size)
{
    if (ms < 0)
        ms = 0;
    int64_t cs = (ms + 5) / 10;
    int64_t h = cs / 360000;
    cs %= 360000;
    int64_t m = cs / 6000;
    cs %= 6000;
    int64_t s = cs / 100;
    cs %= 100;
    snprintf(buf, size, "%" PRId64 ":%02" PRId64 ":%02" PRId64 ".%02" PRId64,
             h, m, s, cs);
}

static bool write_default_ass_header(FILE *fp)
{
    static const char header[] =
        "[Script Info]\n"
        "ScriptType: v4.00+\n"
        "PlayResX: 1920\n"
        "PlayResY: 1080\n"
        "ScaledBorderAndShadow: yes\n"
        "\n"
        "[V4+ Styles]\n"
        "Format: Name, Fontname, Fontsize, PrimaryColour, SecondaryColour, OutlineColour, BackColour, Bold, Italic, Underline, StrikeOut, ScaleX, ScaleY, Spacing, Angle, BorderStyle, Outline, Shadow, Alignment, MarginL, MarginR, MarginV, Encoding\n"
        "Style: Default,Microsoft YaHei,54,&H00FFFFFF,&H000000FF,&H00000000,&H64000000,0,0,0,0,100,100,0,0,1,2,1,2,30,30,36,1\n"
        "\n"
        "[Events]\n"
        "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n";
    return fwrite(header, 1, sizeof(header) - 1, fp) == sizeof(header) - 1;
}

static void write_ass_dialogue_line(FILE *fp, int64_t start_ms, int64_t end_ms,
                                    const char *rect_ass)
{
    if (!rect_ass || !rect_ass[0])
        return;

    char start_str[32], end_str[32];
    format_ass_time(start_ms, start_str, sizeof(start_str));
    format_ass_time(end_ms, end_str, sizeof(end_str));

    // FFmpeg's decoded ASS rect string starts with:
    //   ReadOrder,Layer,Style,Name,MarginL,MarginR,MarginV,Effect,Text
    // or occasionally already "Dialogue: ..."
    if (strncmp(rect_ass, "Dialogue:", 9) == 0) {
        fprintf(fp, "%s", rect_ass);
        size_t len = strlen(rect_ass);
        if (len == 0 || rect_ass[len - 1] != '\n')
            fputc('\n', fp);
        return;
    }

    const char *p = strchr(rect_ass, ','); // skip ReadOrder
    if (!p) {
        fprintf(fp, "Dialogue: 0,%s,%s,Default,,0,0,0,,%s\n",
                start_str, end_str, rect_ass);
        return;
    }
    p++; // now at Layer,...
    const char *after_layer = strchr(p, ',');
    if (!after_layer) {
        fprintf(fp, "Dialogue: 0,%s,%s,Default,,0,0,0,,%s\n",
                start_str, end_str, p);
        return;
    }

    int layer_len = (int)(after_layer - p);
    const char *rest = after_layer + 1; // Style,Name,MarginL,MarginR,MarginV,Effect,Text

    // Trim trailing CR/LF from rest
    size_t rest_len = strlen(rest);
    while (rest_len > 0 && (rest[rest_len - 1] == '\n' || rest[rest_len - 1] == '\r'))
        rest_len--;

    fprintf(fp, "Dialogue: %.*s,%s,%s,%.*s\n",
            layer_len, p, start_str, end_str, (int)rest_len, rest);
}

bool mp_export_embedded_subtitle(struct MPContext *mpctx, const char *filename,
                                 int ff_index, const char *out_path)
{
    if (!filename || !filename[0] || !out_path || !out_path[0] || ff_index < 0)
        return false;

    AVFormatContext *fmt = NULL;
    AVCodecContext *dec = NULL;
    AVPacket *pkt = NULL;
    FILE *fp = NULL;
    bool ok = false;

    if (avformat_open_input(&fmt, filename, NULL, NULL) < 0) {
        MP_ERR(mpctx, "export-subtitle: failed to open '%s'\n", filename);
        goto cleanup;
    }

    if (avformat_find_stream_info(fmt, NULL) < 0) {
        MP_ERR(mpctx, "export-subtitle: failed to read stream info\n");
        goto cleanup;
    }

    if ((unsigned)ff_index >= fmt->nb_streams) {
        MP_ERR(mpctx, "export-subtitle: invalid stream index %d\n", ff_index);
        goto cleanup;
    }

    // Discard all other streams so demuxing skips video/audio decoding completely
    for (unsigned i = 0; i < fmt->nb_streams; i++) {
        if ((int)i != ff_index)
            fmt->streams[i]->discard = AVDISCARD_ALL;
    }

    AVStream *st = fmt->streams[ff_index];
    if (st->codecpar->codec_type != AVMEDIA_TYPE_SUBTITLE) {
        MP_ERR(mpctx, "export-subtitle: stream %d is not a subtitle stream\n", ff_index);
        goto cleanup;
    }

    const AVCodec *codec = avcodec_find_decoder(st->codecpar->codec_id);
    if (!codec) {
        MP_ERR(mpctx, "export-subtitle: decoder not found for codec_id %d\n",
               st->codecpar->codec_id);
        goto cleanup;
    }

    // Reject bitmap subtitle codecs
    const AVCodecDescriptor *desc = avcodec_descriptor_get(st->codecpar->codec_id);
    if (desc && (desc->props & AV_CODEC_PROP_BITMAP_SUB)) {
        MP_ERR(mpctx, "export-subtitle: bitmap subtitle '%s' cannot be exported as text\n",
               desc->name);
        goto cleanup;
    }

    dec = avcodec_alloc_context3(codec);
    if (!dec || avcodec_parameters_to_context(dec, st->codecpar) < 0 ||
        avcodec_open2(dec, codec, NULL) < 0)
    {
        MP_ERR(mpctx, "export-subtitle: failed to open subtitle decoder\n");
        goto cleanup;
    }

    fp = fopen(out_path, "wb");
    if (!fp) {
        MP_ERR(mpctx, "export-subtitle: failed to create '%s'\n", out_path);
        goto cleanup;
    }

    if (dec->subtitle_header && dec->subtitle_header_size > 0) {
        fwrite(dec->subtitle_header, 1, dec->subtitle_header_size, fp);
        if (dec->subtitle_header[dec->subtitle_header_size - 1] != '\n')
            fputc('\n', fp);
        // Ensure [Events] header is present
        if (!strstr((const char *)dec->subtitle_header, "[Events]")) {
            static const char events_hdr[] =
                "\n[Events]\n"
                "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\n";
            fwrite(events_hdr, 1, sizeof(events_hdr) - 1, fp);
        }
    } else {
        write_default_ass_header(fp);
    }

    pkt = av_packet_alloc();
    if (!pkt)
        goto cleanup;

    int exported_lines = 0;
    while (av_read_frame(fmt, pkt) >= 0) {
        if (pkt->stream_index != ff_index) {
            av_packet_unref(pkt);
            continue;
        }

        AVSubtitle sub;
        int got_sub = 0;
        int ret = avcodec_decode_subtitle2(dec, &sub, &got_sub, pkt);
        if (ret >= 0 && got_sub) {
            int64_t pts_ms = 0;
            if (sub.pts != AV_NOPTS_VALUE) {
                pts_ms = av_rescale_q(sub.pts, AV_TIME_BASE_Q, (AVRational){1, 1000});
            } else if (pkt->pts != AV_NOPTS_VALUE) {
                pts_ms = av_rescale_q(pkt->pts, st->time_base, (AVRational){1, 1000});
            }
            int64_t start_ms = pts_ms + (int64_t)sub.start_display_time;
            int64_t end_ms = pts_ms + (int64_t)sub.end_display_time;
            if (end_ms <= start_ms) {
                if (pkt->duration > 0) {
                    end_ms = start_ms + av_rescale_q(pkt->duration, st->time_base, (AVRational){1, 1000});
                } else {
                    end_ms = start_ms + 3000;
                }
            }

            for (unsigned i = 0; i < sub.num_rects; i++) {
                AVSubtitleRect *rect = sub.rects[i];
                if (rect->type == SUBTITLE_ASS && rect->ass && rect->ass[0]) {
                    write_ass_dialogue_line(fp, start_ms, end_ms, rect->ass);
                    exported_lines++;
                } else if (rect->type == SUBTITLE_TEXT && rect->text && rect->text[0]) {
                    char start_str[32], end_str[32];
                    format_ass_time(start_ms, start_str, sizeof(start_str));
                    format_ass_time(end_ms, end_str, sizeof(end_str));
                    fprintf(fp, "Dialogue: 0,%s,%s,Default,,0,0,0,,%s\n",
                            start_str, end_str, rect->text);
                    exported_lines++;
                }
            }
            avsubtitle_free(&sub);
        }
        av_packet_unref(pkt);
    }

    ok = (exported_lines > 0);
    if (!ok) {
        MP_WARN(mpctx, "export-subtitle: no text subtitle events found in stream %d\n", ff_index);
    }

cleanup:
    if (pkt)
        av_packet_free(&pkt);
    if (fp)
        fclose(fp);
    if (dec)
        avcodec_free_context(&dec);
    if (fmt)
        avformat_close_input(&fmt);
    return ok;
}
