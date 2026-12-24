package com.resolibre

import androidx.media3.common.C
import androidx.media3.datasource.BaseDataSource
import androidx.media3.datasource.DataSpec
import java.io.IOException
import java.net.InetAddress
import java.net.Proxy
import java.util.UUID
import java.util.concurrent.TimeUnit
import okhttp3.*
import okhttp3.HttpUrl.Companion.toHttpUrl
import okhttp3.MediaType.Companion.toMediaType
import okhttp3.RequestBody.Companion.toRequestBody
import org.json.JSONObject

/** A single origin and ephemeral login shared by catalog requests and the audio loader. */
internal class JellyfinApi(address: String) {
    private val origin = address.toHttpUrl()
    private val clear = !origin.isHttps
    private val client: OkHttpClient
    private val base: HttpUrl
    private val device = UUID.randomUUID().toString().replace("-", "")
    private var auth =
        """MediaBrowser Client="ReSolibre", Device="Android", DeviceId="$device", Version="0.1.0""""
            .trim()

    init {
        require(address.length <= 512 && origin.username.isEmpty() && origin.password.isEmpty())
        require(origin.query == null && origin.fragment == null && origin.encodedPath == "/")
        val builder =
            OkHttpClient.Builder()
                .proxy(Proxy.NO_PROXY)
                .followRedirects(false)
                .followSslRedirects(false)
                .retryOnConnectionFailure(false)
                .connectTimeout(6, TimeUnit.SECONDS)
                .readTimeout(10, TimeUnit.SECONDS)
        // Keep cleartext disabled for every real domain. Check each socket destination
        // before connecting, including after re-resolution on a new network.
        if (clear)
            builder.dns(
                object : Dns {
                    /** Reject public addresses, including mixed DNS replies. */
                    override fun lookup(hostname: String): List<InetAddress> {
                        val addresses = Dns.SYSTEM.lookup(origin.host)
                        if (
                            hostname != "jellyfin.invalid" ||
                                !addresses.all {
                                    it.isLoopbackAddress ||
                                        (it.address.size == 4 && it.isSiteLocalAddress) ||
                                        (it.address.size == 16 &&
                                            (it.address[0].toInt() and 254) == 252)
                                }
                        )
                            throw java.net.UnknownHostException()
                        return addresses
                    }
                }
            )
        client = builder.build()
        base = if (clear) origin.newBuilder().host("jellyfin.invalid").build() else origin
    }

    /** Retain only the session token after login. */
    fun login(user: String, password: String) {
        require(user.length in 1..256 && password.length <= 1024)
        val credentials = JSONObject().put("Username", user).put("Pw", password)
        val token = json("Users/AuthenticateByName", body = credentials).getString("AccessToken")
        require(token.matches(Regex("[a-zA-Z0-9._~-]{1,512}")))
        auth += ", Token=\"$token\""
    }

    /** Only callers here provide paths. Server metadata never supplies a URL. */
    private fun request(path: String, filters: Map<String, String>): Request.Builder {
        val url = base.newBuilder().addPathSegments(path)
        filters.forEach { (key, value) -> url.addQueryParameter(key, value) }
        val builder = Request.Builder().url(url.build()).header("Authorization", auth)
        if (clear) builder.header("Host", origin.toString().substringAfter("://").removeSuffix("/"))
        return builder
    }

    /** Bound decompressed JSON and the whole catalog call, even on a trickling response. */
    fun json(
        path: String,
        filters: Map<String, String> = emptyMap(),
        body: JSONObject? = null,
    ): JSONObject {
        // Some servers close after sending a fixed-length reply. Do not retry logins
        // or assume that socket is still usable for the next authenticated request.
        val builder =
            request(path, filters)
                .header("Accept", "application/json")
                .header("Connection", "close")
        if (body != null)
            builder.post(body.toString().toRequestBody("application/json".toMediaType()))
        val call = client.newCall(builder.build())
        call.timeout().timeout(15, TimeUnit.SECONDS)
        call.execute().use {
            val payload = checkNotNull(it.body)
            require(it.code == 200 && payload.contentType()?.subtype == "json")
            require(!payload.source().request(2097153))
            return JSONObject(payload.string())
        }
    }

    /** Require the original byte interval for seekable progressive Media3 playback. */
    fun stream(id: String, start: Long, analysis: Boolean = false): Response {
        val request =
            request("Audio/$id/stream", mapOf("static" to "true"))
                .header("Accept-Encoding", "identity")
                .header("Connection", "close")
                .header("Range", "bytes=$start-")
                .build()
        val call = client.newCall(request)
        if (analysis) call.timeout().timeout(120, TimeUnit.SECONDS)
        val response = call.execute()
        val range = response.header("Content-Range").orEmpty()
        val length = response.body?.contentLength() ?: -1
        val valid = length > 0 && length < (1L shl 42) && start in 0 until (1L shl 42)
        val end = start + length
        if (
            valid &&
                ((response.code == 200 && start == 0L) ||
                    (response.code == 206 && range == "bytes $start-${end-1}/$end"))
        )
            return response
        response.close()
        throw IOException("Audio unavailable")
    }

    /** Stop outstanding requests when the service or login closes. */
    fun close() {
        client.dispatcher.cancelAll()
        client.connectionPool.evictAll()
    }
}

/** Only an opaque local occurrence is visible to Media3 and system controllers. */
internal data class JellyfinAudio(val api: JellyfinApi, val id: String)

/** A null start appends without changing playback. */
internal class MusicPage(val songs: List<Track>, val start: Int?)

@androidx.annotation.OptIn(androidx.media3.common.util.UnstableApi::class)
internal class JellyfinSource(private val resolve: (Long) -> JellyfinAudio?) :
    BaseDataSource(true) {
    private var response: Response? = null
    private var uri: android.net.Uri? = null

    /** Resolve the selected occurrence again on every seek. */
    override fun open(dataSpec: DataSpec): Long {
        val id = dataSpec.uri.schemeSpecificPart?.toLongOrNull()
        if (dataSpec.uri.scheme != "jellyfin" || id == null) throw IOException("Invalid occurrence")
        val selection = resolve(id) ?: throw IOException("Selection expired")
        transferInitializing(dataSpec)
        val stream = selection.api.stream(selection.id, dataSpec.position)
        response = stream
        uri = dataSpec.uri
        transferStarted(dataSpec)
        return stream.body!!.contentLength()
    }

    /** Deliver original bytes without retaining the audio in memory. */
    override fun read(buffer: ByteArray, offset: Int, length: Int): Int {
        if (length == 0) return 0
        val count =
            response?.body?.byteStream()?.read(buffer, offset, length) ?: C.RESULT_END_OF_INPUT
        if (count > 0) bytesTransferred(count)
        return count
    }

    /** Hide the server origin from the player. */
    override fun getUri() = uri

    /** End an active transfer once, including cancelled seeks. */
    override fun close() {
        val active = response ?: return
        response = null
        uri = null
        active.close()
        transferEnded()
    }
}
