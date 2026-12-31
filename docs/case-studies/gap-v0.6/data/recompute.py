"""Recompute the published GAP aggregates and render the paired Linux benchmarks."""
import argparse
import csv
from html import escape
from pathlib import Path

DATA = Path(__file__).resolve().parent
FIGURE = DATA.parent / "performance.svg"


def read(name):
    with (DATA / f"{name}.csv").open(encoding="utf-8", newline="") as stream:
        return list(csv.DictReader(stream))


def total(rows, field):
    return sum(int(r[field]) for r in rows)


def verify():
    stages, controls, runs = map(read, ("stages", "controls", "crosschecks"))
    assert len(stages) == 6 and {s["stage"] for s in stages} == {f"M{i}" for i in range(1, 7)}
    assert len(controls) == len({c["rule"] for c in controls}) == 25
    for c in controls:
        assert all(c[k] in {"0", "1"} for k in ("python_raw_pass", "rust_raw_pass", "shared_failure"))
        assert (c["shared_failure"] == "1") == (c["python_raw_pass"] == c["rust_raw_pass"] == "0")
    for stage in stages:
        rules = [r for r in controls if r["stage"] == stage["stage"]]
        assert len(rules) == int(stage["science"])
        regular = sum(int(stage[k]) for k in ("differential", "property", "metamorphic"))
        assert int(stage["checks"]) == regular + len(rules)
        assert int(stage["raw_pass"]) == regular + total(rules, "rust_raw_pass")
        assert int(stage["raw_pass"]) == int(stage["checks"]) - total(rules, "shared_failure")
    assert [total(stages, k) for k in ("differential", "property", "metamorphic")] == [696, 323, 9]
    assert total(stages, "sealed_cases") == 151
    # The project-wide unit command contributes once, outside the milestone rows.
    passed, checks = (1 + total(stages, k) for k in ("raw_pass", "checks"))
    assert (passed, checks) == (1045, 1054)
    assert checks - len(controls) == 1029
    supported = [c for c in controls if c["upstream_basis"]]
    scores = [total(supported, f"{language}_raw_pass") for language in ("python", "rust")]
    faults = sum(len(c["mutations"].split("|")) for c in controls)
    assert len(supported) == 24 and scores == [14, 15] and faults == 76
    assert total(controls, "rust_raw_pass") == 16
    failures = [c for c in controls if c["shared_failure"] == "1"]
    assert all(c["issue"] and c["finding"] for c in failures)
    assert len(failures) == 9 and len({c["issue"] for c in failures}) == 8
    assert len({c["finding"] for c in failures}) == 9
    assert len(runs) == 7
    for r in runs:
        assert int(r["inputs"]) == sum(int(r[k]) for k in
                                       ("agree", "candidate_wrong", "peer_wrong", "unresolved"))
    final, = [r for r in runs if r["complete"] == "1"]
    assert final["rust_id"] == "9bcf47a85c74"
    for field, count in (("inputs", 1225), ("reference_ran", 360), ("probes", 46)):
        assert total(stages, field) == int(final[field]) == count
    assert int(final["agree"]) == 1225 and int(final["reference_timeout"]) == 0
    print(f"Sealed checks {passed}/{checks}, including the unit command once")
    print(f"Supported science passes: Python {scores[0]}, Rust {scores[1]} of {len(controls)}")
    print(f"Shared failures {len(failures)}, unknown {len(controls)-len(supported)}, mutations {faults}")
    print(f"Cross-check: {final['agree']}/{final['inputs']}, reference runs {final['reference_ran']}")


def linux_runs():
    data = read("benchmarks")
    assert len(data) == len({r["record_id"] for r in data}) == 9
    assert all(int(row["records"]) == 737 * int(row["copies"]) for row in data)
    by_id = {r["rust_id"]: r for r in data if r["platform"] == "Linux-WSL2"
             and r["copies"] == "7200" and r["runs_per_program"] == "5"}
    rows = [by_id[key] for key in ("101c71d59a49", "23a54eb28a64", "9bcf47a85c74")]
    final = rows[-1]
    speed = float(final["python_median_s"]) / float(final["rust_median_s"])
    rss = int(final["rust_peak_rss_bytes"]) / int(final["python_peak_rss_bytes"])
    assert (round(speed, 2), round(100 * rss, 2)) == (5.72, 7.18)
    print(f"Linux x7200 final: {speed:.4f}x speedup, {rss:.4%} of Python peak RSS")
    return rows


def render(rows):
    """Each panel starts at zero. RSS values use binary MiB."""
    svg = [
        '<svg xmlns="http://www.w3.org/2000/svg" width="1240" height="590" '
        'viewBox="0 0 1240 590" role="img" aria-labelledby="title desc">',
        '<title id="title">酵母 GTF 转换为 BED 的用时与峰值内存</title>',
        '<desc id="desc">每一组对比同轮 Rust 与 Python。优化后 Rust 耗时缩短，'
        '峰值内存变化很小。完整数值见 benchmarks.csv。</desc>',
        '<rect width="1240" height="590" fill="white"/>',
        '<g font-family="Inter,Segoe UI,Microsoft YaHei,PingFang SC,Noto Sans CJK SC,sans-serif" '
        'fill="#142e39" style="font-variant-numeric:tabular-nums">',
    ]
    teal, blue, muted = "#08796e", "#536e95", "#4e6570"

    def text(x, y, value, size=20, weight=400, color="#142e39", anchor="start"):
        svg.append(f'<text x="{x}" y="{y}" font-size="{size}" font-weight="{weight}" '
                   f'fill="{color}" text-anchor="{anchor}">{escape(str(value))}</text>')

    def rect(x, y, width, height, fill):
        svg.append(f'<rect x="{x}" y="{y}" width="{width:.2f}" height="{height}" fill="{fill}"/>')

    text(36, 49, "酵母 GTF 转换为 BED 的用时与峰值内存", 30, 700)
    text(36, 85, "5,306,400 条注释记录   /   WSL2 · 单核   /   预热 1 次，每个程序测量 5 次", 19, 400, muted)
    for x, name, color in ((945, "Rust", teal), (1055, "Python", blue)):
        rect(x, 32, 22, 17, color)
        text(x + 32, 48, name, 20, 600)
    rect(36, 110, 1168, 1, "#c4d2d6")
    labels = ("扫描优化前", "扫描优化后", "六阶段合并后")
    for i, r in enumerate(rows):
        y = 196 + 98 * i
        text(36, y + 19, labels[i], 21, 600)
        text(36, y + 46, r["rust_id"], 17, 400, muted)
    for x, title, field, divisor, step, precision in [
        (244, "用时中位数（秒）", "median_s", 1, 15, 2),
        (759, "峰值 RSS（MiB）", "peak_rss_bytes", 2**20, 1750, 1),
    ]:
        text(x, 150, title, 23, 600)
        for tick in range(5):
            pos = x + 88 * tick
            rect(pos, 186, 1, 269, "#a9bcc4" if tick == 0 else "#e0e7eb")
            text(pos, 481, step * tick, 16, 400, muted, "middle")
        for i, r in enumerate(rows):
            for offset, (language, color) in enumerate((("rust", teal), ("python", blue))):
                v = float(r[f"{language}_{field}"]) / divisor
                width = v * 88 / step
                y = 196 + 98 * i + 30 * offset
                rect(x, y, width, 22, color)
                text(round(x + width + 9), y + 18, f"{v:,.{precision}f}", 18, 600, color)
    rect(36, 504, 1168, 1, "#c4d2d6")
    text(36, 539, "每行使用同轮 Python 测量值。输入由同一条酵母染色体的 737 条记录扩增，未加载基因组。", 18, 400, muted)
    text(36, 568, "两份 BED 均逐字节一致。开发基准仅覆盖注释转换，不代表全流程性能或独立验收。", 18, 400, muted)
    return "\n".join(svg + ["</g>", "</svg>", ""])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--write", action="store_true", help="Regenerate performance.svg")
    args = parser.parse_args()
    if not __debug__:
        raise SystemExit("Run without -O to keep the consistency checks enabled.")
    verify()
    chart = render(linux_runs())
    if args.write:
        FIGURE.write_bytes(chart.encode("utf-8"))
    else:
        assert FIGURE.read_text(encoding="utf-8") == chart, "Figure differs from CSV data"
        print("Figure matches the benchmark data.")
