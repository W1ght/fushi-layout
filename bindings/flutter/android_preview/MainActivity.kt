package dev.fushilayout.fl_view_example

import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel
import java.io.File

class MainActivity : FlutterActivity() {
    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        // 只解析系统安装目录下的固定文件。通道不接受命令、地址或用户文件路径。
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dev.fushilayout.preview/host")
            .setMethodCallHandler { call, result ->
                if (call.method != "executable") {
                    result.notImplemented()
                } else {
                    val host = File(applicationInfo.nativeLibraryDir, "libfl_view_host.so")
                    if (host.isFile && host.canExecute()) result.success(host.absolutePath)
                    else result.error("missing_host", "排版宿主未安装", null)
                }
            }
    }
}
