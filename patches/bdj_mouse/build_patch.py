"""Build and apply the libbluray 1.3.2 BD-J mouse enhancement patch.

Usage:
    python patches/bdj_mouse/build_patch.py [--vlc-dir <path>] [--jre-dir <path>] [--javac <path>]

Defaults to `<repo_root>/runtime/vlc` and `<repo_root>/runtime/jre8`.
"""

import argparse
import os
import pathlib
import shutil
import subprocess
import zipfile


def find_javac(explicit: str | None) -> str:
    if explicit:
        return explicit
    from_path = shutil.which("javac")
    if from_path:
        return from_path
    java_home = os.environ.get("JAVA_HOME")
    if java_home:
        cand = pathlib.Path(java_home) / "bin" / ("javac.exe" if os.name == "nt" else "javac")
        if cand.is_file():
            return str(cand)
    for ver in ("jdk-21", "jdk-17", "jdk-11", "jdk1.8"):
        base = pathlib.Path(r"C:\Program Files\Java")
        if base.is_dir():
            for d in sorted(base.glob(f"{ver}*"), reverse=True):
                cand = d / "bin" / "javac.exe"
                if cand.is_file():
                    return str(cand)
    raise FileNotFoundError("javac not found; pass --javac or add JDK to PATH / JAVA_HOME")


def patch_jar(src_jar: pathlib.Path, dst_jar: pathlib.Path, replacements: dict[str, pathlib.Path]) -> None:
    tmp = dst_jar.with_suffix(dst_jar.suffix + ".tmp")
    replaced = set()
    with zipfile.ZipFile(src_jar, "r") as zin, zipfile.ZipFile(tmp, "w", zipfile.ZIP_DEFLATED) as zout:
        for item in zin.infolist():
            if item.filename in replacements:
                zout.writestr(item.filename, replacements[item.filename].read_bytes())
                replaced.add(item.filename)
            else:
                zout.writestr(item, zin.read(item.filename))
        for k, fp in replacements.items():
            if k not in replaced:
                zout.writestr(k, fp.read_bytes())
    shutil.move(tmp, dst_jar)
    print(f"Patched {dst_jar.name} -> {list(replacements.keys())}")


def main() -> None:
    patch_root = pathlib.Path(__file__).resolve().parent
    repo_root = patch_root.parent.parent

    parser = argparse.ArgumentParser(description="Compile & patch libbluray BD-J mouse support JARs")
    parser.add_argument("--vlc-dir", type=pathlib.Path, default=repo_root / "runtime" / "vlc")
    parser.add_argument("--jar-dir", type=pathlib.Path, default=None, help="Override directory containing libbluray-j2se-*.jar (e.g. /usr/share/java)")
    parser.add_argument("--jre-dir", type=pathlib.Path, default=repo_root / "runtime" / "jre8")
    parser.add_argument("--javac", type=str, default=None)
    args = parser.parse_args()

    javac = find_javac(args.javac)
    jre8_rt = args.jre_dir / "lib" / "rt.jar"
    if not jre8_rt.is_file() and (args.jre_dir / "jre" / "lib" / "rt.jar").is_file():
        jre8_rt = args.jre_dir / "jre" / "lib" / "rt.jar"
    access_dir = args.jar_dir if args.jar_dir else (args.vlc_dir / "plugins" / "access")
    j2se_matches = sorted(access_dir.glob("libbluray-j2se-*.jar"))
    awt_matches = sorted(access_dir.glob("libbluray-awt-j2se-*.jar"))
    if not j2se_matches or not awt_matches:
        raise FileNotFoundError(f"libbluray-j2se-*.jar / libbluray-awt-j2se-*.jar not found in {access_dir}")
    jar_j2se = j2se_matches[0]
    jar_awt = awt_matches[0]
    src_dir = patch_root / "src"
    out_dir = patch_root / "out"
    backup_dir = patch_root / "backup"

    for req in (jre8_rt, jar_j2se, jar_awt):
        if not req.is_file():
            raise FileNotFoundError(f"Required runtime file not found: {req}")

    out_dir.mkdir(parents=True, exist_ok=True)
    backup_dir.mkdir(parents=True, exist_ok=True)

    # First run: back up original upstream JARs before patching
    for jar in (jar_j2se, jar_awt):
        bk = backup_dir / jar.name
        if not bk.exists():
            shutil.copy2(jar, bk)
            print("Backed up:", bk)

    bk_j2se = backup_dir / jar_j2se.name
    bk_awt = backup_dir / jar_awt.name

    sep = ";" if os.name == "nt" else ":"
    cmd = [
        javac,
        "-encoding", "UTF-8",
        "-source", "8",
        "-target", "8",
        "-bootclasspath", f"{bk_j2se}{sep}{bk_awt}{sep}{jre8_rt}",
        "-d", str(out_dir),
        str(src_dir / "org" / "havi" / "ui" / "event" / "HMouseCapabilities.java"),
        str(src_dir / "java" / "awt" / "BDJHelper.java"),
    ]
    print("Running:", " ".join(cmd))
    res = subprocess.run(cmd, capture_output=True)
    if res.stdout:
        print(res.stdout.decode("utf-8", "replace"))
    if res.returncode != 0:
        print("STDERR:", res.stderr.decode("utf-8", "replace"))
        raise SystemExit(res.returncode)

    awt_repl: dict[str, pathlib.Path] = {}
    for cls in sorted((out_dir / "java" / "awt").glob("BDJHelper*.class")):
        awt_repl[f"java/awt/{cls.name}"] = cls

    j2se_repl = {
        "org/havi/ui/event/HMouseCapabilities.class": (
            out_dir / "org" / "havi" / "ui" / "event" / "HMouseCapabilities.class"
        )
    }

    patch_jar(bk_awt, jar_awt, awt_repl)
    patch_jar(bk_j2se, jar_j2se, j2se_repl)
    print("ALL PATCHED OK!")


if __name__ == "__main__":
    main()
