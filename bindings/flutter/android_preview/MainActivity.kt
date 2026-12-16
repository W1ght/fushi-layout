package dev.fushilayout.fl_view_example

import android.content.res.AssetManager
import io.flutter.embedding.android.FlutterActivity
import io.flutter.embedding.engine.FlutterEngine
import io.flutter.plugin.common.MethodChannel
import org.json.JSONObject
import java.io.File
import java.io.DataOutputStream
import java.util.concurrent.Executors

// 分页、连续阅读和重排候选各自持有宿主。通道不接收命令或文件路径。
class MainActivity : FlutterActivity() {
    private val hosts = mutableMapOf<Int, PreviewHost>()
    private var next = 0

    override fun configureFlutterEngine(flutterEngine: FlutterEngine) {
        super.configureFlutterEngine(flutterEngine)
        MethodChannel(flutterEngine.dartExecutor.binaryMessenger, "dev.fushilayout.preview/host")
            .setMethodCallHandler { call, result ->
                when (call.method) {
                    "open" -> {
                        val file = File(applicationInfo.nativeLibraryDir, "libfl_view_host.so")
                        if (!file.isFile || !file.canExecute() || hosts.size >= 8) {
                            result.error("unavailable", "排版宿主不可用", null)
                        } else {
                            val id = ++next
                            hosts[id] = PreviewHost(file, assets)
                            result.success(id)
                        }
                    }
                    "send" -> {
                        val host = hosts[call.argument<Int>("id")]
                        val line = call.argument<String>("line")
                        if (host == null || line == null) result.error("invalid", "无效会话", null)
                        else host.send(line, result)
                    }
                    "close" -> {
                        hosts.remove(call.arguments as? Int)?.close()
                        result.success(null)
                    }
                    else -> result.notImplemented()
                }
            }
    }

    override fun cleanUpFlutterEngine(flutterEngine: FlutterEngine) {
        hosts.values.forEach { it.close() }
        hosts.clear()
        super.cleanUpFlutterEngine(flutterEngine)
    }
}

// 通过 Android 运行时启动，避免在 ARM 转译的 Dart 进程里 fork 后卡住。
private class PreviewHost(private val file: File, private val assets: AssetManager) {
    private val worker = Executors.newSingleThreadExecutor()
    @Volatile private var closed = false
    @Volatile private var process: Process? = null
    private lateinit var writer: DataOutputStream
    private lateinit var reader: java.io.BufferedReader

    fun close() {
        closed = true
        process?.destroyForcibly()
        worker.shutdown()
    }

    fun send(line: String, result: MethodChannel.Result) {
        worker.execute {
            try {
                check(!closed && '\n' !in line && '\r' !in line)
                val bytes = line.toByteArray()
                require(bytes.size < 1048576)
                if (process == null) {
                    val child = ProcessBuilder(file.absolutePath, "--package")
                        .redirectError(ProcessBuilder.Redirect.INHERIT).start()
                    process = child
                    check(!closed)
                    writer = DataOutputStream(child.outputStream.buffered())
                    reader = child.inputStream.bufferedReader()
                }
                writer.write(bytes)
                writer.writeByte(10)
                writer.flush()
                result.success(receive())
            } catch (e: Exception) {
                process?.destroyForcibly()
                result.error("host", "排版宿主通信失败 ${e.javaClass.simpleName}", null)
            }
        }
    }

    private fun receive(): String {
        var remaining = 128 * 1024 * 1024
        var requests = 0
        while (true) {
            val line = checkNotNull(reader.readLine())
            val reply = JSONObject(line)
            if (!reply.has("resource")) return line
            check(reply.getInt("protocol") == 1 && ++requests <= 512)
            val request = reply.getJSONObject("resource")
            val key = request.getString("key")
            val limit = request.getLong("limit").coerceIn(0L, remaining.toLong()).toInt()
            val allowed = when (request.getString("kind")) {
                "stylesheet" -> key == "fonts.css"
                "font" -> key in setOf("files/NotoSansJP.ttf", "files/NotoSansSC.ttf",
                                      "files/NotoSerif.ttf", "files/NotoSansHebrew.ttf")
                else -> false
            }
            // AssetManager 提供 APK 条目的剩余长度，按原协议回传小端长度和原始字节。
            if (!allowed) writer.writeInt(-1)
            else assets.open("flutter_assets/fonts/$key").use { input ->
                val size = input.available()
                if (size > limit) writer.writeInt(-1)
                else {
                    writer.writeInt(Integer.reverseBytes(size))
                    check(input.copyTo(writer, 65536) == size.toLong())
                    remaining -= size
                }
            }
            writer.flush()
        }
    }
}
