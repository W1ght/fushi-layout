"""从 Flutter 原生模板装配静态阅读器预览，只写 target 中的新工程。"""
import json
import shutil
import sys
from pathlib import Path


def replace(path: Path, old: str, new: str) -> None:
    original = path.read_text(encoding="utf8")
    if original.count(old) != 1:
        raise ValueError(f"Flutter 模板不匹配：{path.name}")
    path.write_text(original.replace(old, new), encoding="utf8", newline="\n")


def prepare(project: Path) -> None:
    repo = Path.cwd()
    app = project / "android/app"
    gradle = app / "build.gradle.kts"
    if project.resolve().parent != (repo / "target").resolve() or not gradle.is_file():
        raise ValueError("只接受 target 下新生成的 Flutter Android 工程")
    src = repo / "bindings/flutter"
    shutil.copyfile(src / "example/lib/font_picker.dart", project / "lib/font_picker.dart")
    shutil.copyfile(src / "example/lib/page_demo.dart", project / "lib/page_demo.dart")
    shutil.copyfile(src / "example/lib/android_preview.dart", project / "lib/main.dart")
    activity = app / "src/main/kotlin/dev/fushilayout/fl_view_example/MainActivity.kt"
    shutil.copyfile(src / "android_preview/MainActivity.kt", activity)
    abis = json.loads(Path(__file__).with_name("abis.json").read_text(encoding="utf8"))
    for row in abis:
        if not row["flutter"]:
            continue
        lib = app / "src/main/jniLibs" / row["abi"]
        lib.mkdir(parents=True)
        host = repo / "target" / row["rust"] / "release/examples/fl_view_host"
        shutil.copyfile(host, lib / "libfl_view_host.so")
    for name in ["THIRD_PARTY_NOTICES", "LICENSE"]:
        shutil.copyfile(repo / name, project / name)
    replace(app / "src/main/AndroidManifest.xml", 'android:label="fl_view_example"',
            'android:label="Fushi 排版预览"')
    replace(gradle, "minSdk = flutter.minSdkVersion", "minSdk = 26")
    replace(gradle, "    buildTypes {", """    packaging {
        jniLibs {
            useLegacyPackaging = true
            keepDebugSymbols.add("**/libfl_view_host.so")
        }
    }
    buildTypes {""")
    config = project / "android/gradle.properties"
    replace(config, "-Xmx8G", "-Xmx2048m")
    (project / "pubspec.yaml").write_text("""name: fl_view_example
publish_to: none
environment:
  sdk: '>=3.5.0 <4.0.0'
dependencies:
  flutter:
    sdk: flutter
  fushi_layout:
    path: ../../bindings/flutter
flutter:
  uses-material-design: true
  assets:
    - fonts/fonts.css
    - fonts/files/
    - THIRD_PARTY_NOTICES
    - LICENSE
    - NotoSansJP.ttf.OFL.txt
    - NotoSansSC.ttf.OFL.txt
    - NotoSerif.ttf.OFL.txt
    - NotoSansHebrew.ttf.OFL.txt
""", encoding="utf8", newline="\n")


if __name__ == "__main__":
    prepare(Path(sys.argv[1]))
