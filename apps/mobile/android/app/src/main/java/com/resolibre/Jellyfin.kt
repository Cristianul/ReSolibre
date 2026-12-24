package com.resolibre

import org.json.JSONArray
import org.json.JSONObject

/** All mutable navigation state belongs to one background worker per playback service. */
internal class Jellyfin {
    private class Entry(item: JSONObject) {
        val id =
            item.getString("Id").lowercase().also { require(it.matches(Regex("[a-fA-F0-9]{32}"))) }
        val name = label(item.getString("Name")).ifEmpty { "Untitled" }
        val kind = item.optString("Type")
        val artist =
            label(item.optJSONArray("Artists")?.optString(0) ?: item.optString("AlbumArtist"))
        val ms = (item.optLong("RunTimeTicks") / 10000).coerceIn(0, Int.MAX_VALUE.toLong())

        /** Strip server identifiers before crossing the React bridge. */
        fun display(): JSONObject =
            JSONObject()
                .put("title", name)
                .put("detail", artist)
                .put("seconds", ms / 1000)
                .put("playable", kind == "Audio")
                .put("collection", kind in listOf("MusicArtist", "MusicAlbum", "Playlist"))
    }

    private data class View(
        val section: Int,
        val heading: String,
        val parent: Entry? = null,
        val search: String = "",
        val offset: Int = 0,
    )

    @Volatile private var api: JellyfinApi? = null
    private var libraries = listOf<Entry>()
    private var library = 0
    private var views = listOf<View>()
    private var rows = listOf<Entry>()
    private var page = 0L
    private var nextId = -1L
    private var total = 0
    private val sections =
        listOf("Artists", "Albums", "Songs", "Playlists", "Favorites", "Recently added")

    /** Open the first music view only after successful authentication. */
    private fun connect(data: JSONObject) {
        check(api == null)
        val client = JellyfinApi(data.getString("address"))
        try {
            client.login(data.getString("user"), data.getString("password"))
            val items = client.json("UserViews").getJSONArray("Items")
            require(items.length() in 1..1024)
            libraries =
                (0 until items.length())
                    .map { items.getJSONObject(it) }
                    .filter { it.optString("CollectionType") == "music" }
                    .map { Entry(it) }
            require(libraries.isNotEmpty())
            api = client
            load(0, listOf(View(1, sections[1])))
        } catch (failure: Exception) {
            close()
            client.close()
            throw failure
        }
    }

    /** Translate typed music sections into user-scoped API filters. */
    private fun query(index: Int, view: View, limit: Int): JSONObject {
        val parent = view.parent
        val args =
            mutableMapOf(
                "Recursive" to "true",
                "ParentId" to libraries[index].id,
                "SortBy" to "SortName",
            )
        var path = "Items"
        when {
            parent?.kind == "Playlist" -> {
                path = "Playlists/${parent.id}/Items"
                args.clear()
            }
            parent?.kind == "MusicArtist" -> {
                args["IncludeItemTypes"] = "MusicAlbum"
                args["ArtistIds"] = parent.id
            }
            parent?.kind == "MusicAlbum" -> {
                args["ParentId"] = parent.id
                args["IncludeItemTypes"] = "Audio"
                args["SortBy"] = "ParentIndexNumber,IndexNumber,SortName"
            }
            view.section == 0 -> path = "Artists"
            view.section == 1 -> args["IncludeItemTypes"] = "MusicAlbum"
            view.section == 2 -> args["IncludeItemTypes"] = "Audio"
            view.section == 3 -> {
                args.remove("ParentId")
                args["IncludeItemTypes"] = "Playlist"
                args["MediaTypes"] = "Audio"
            }
            view.section == 5 -> {
                args["IncludeItemTypes"] = "Audio"
                args["SortBy"] = "DateCreated,SortName"
                args["SortOrder"] = "Descending,Ascending"
            }
            else -> {
                args["IncludeItemTypes"] = "Audio,MusicAlbum,MusicArtist"
                if (view.section == 4) args["IsFavorite"] = "true"
                else args["SearchTerm"] = view.search
            }
        }
        args["StartIndex"] = view.offset.toString()
        args["Limit"] = limit.toString()
        args["EnableTotalRecordCount"] = "true"
        return checkNotNull(api).json(path, args)
    }

    /** Apply identical bounds to visible pages and background imports. */
    private fun readPage(index: Int, view: View, limit: Int): Pair<Int, List<Entry>> {
        val result = query(index, view, limit)
        val count = result.getLong("TotalRecordCount")
        val items = result.getJSONArray("Items")
        require(count in 0..10000000 && items.length() <= limit)
        require(
            if (items.length() == 0) view.offset >= count else view.offset + items.length() <= count
        )
        return count.toInt() to (0 until items.length()).map { Entry(items.getJSONObject(it)) }
    }

    /** Collect the whole view in server order without changing navigation on failure. */
    private fun collectAll(): List<Entry> {
        val songs = linkedMapOf<String, Entry>()
        val visited = mutableSetOf<String>()
        val started = System.nanoTime()
        var requests = 0
        var scanned = 0

        /** Only artists can have another collection level below them. */
        fun visit(view: View, expected: Int? = null) {
            var offset = 0
            var count = expected
            do {
                check(++requests <= 6000 && System.nanoTime() - started < 300_000_000_000L)
                val (size, entries) = readPage(library, view.copy(offset = offset), 100)
                check(count == null || count == size)
                count = size
                scanned += entries.size
                check(scanned <= 20000)
                for (entry in entries) {
                    when (entry.kind) {
                        "Audio" -> {
                            songs.putIfAbsent(entry.id, entry)
                            check(songs.size <= 5000)
                        }
                        "MusicAlbum",
                        "MusicArtist",
                        "Playlist" -> {
                            check(
                                view.parent == null ||
                                    (view.parent.kind == "MusicArtist" &&
                                        entry.kind == "MusicAlbum")
                            )
                            if (visited.add(entry.id)) {
                                visit(View(view.section, entry.name, entry))
                            }
                        }
                    }
                }
                offset += entries.size
            } while (offset < size)
        }

        check(total > 0 && rows.isNotEmpty())
        visit(views.last(), total)
        return songs.values.toList()
    }

    /** Commit navigation only after the new page validates. */
    private fun load(index: Int, stack: List<View>) {
        require(stack.size in 1..8)
        val (count, entries) = readPage(index, stack.last(), 12)
        rows = entries
        views = stack
        library = index
        total = count
        page++
    }

    /** Play targets one song. Explicit imports contain the full validated selection. */
    private fun queue(entries: List<Entry>, play: Boolean): MusicPage {
        val client = checkNotNull(api)
        val songs = mutableListOf<Track>()
        for (entry in entries) {
            check(entry.kind == "Audio")
            val source = JellyfinAudio(client, entry.id)
            songs.add(Track(nextId--, entry.name, entry.artist, -1, entry.ms, source))
        }
        check(songs.isNotEmpty())
        return MusicPage(songs, if (play) 0 else null)
    }

    /** Resolve one gesture against the last committed page. */
    fun apply(data: JSONObject): MusicPage? {
        if (data.has("address")) {
            connect(data)
            return null
        }
        if (!data.has("intent")) return null
        check(data.getLong("page") == page)
        val intent = data.get("intent")
        val view = views.last()
        when (intent) {
            "disconnect" -> {
                close()
                views = emptyList()
                libraries = emptyList()
                rows = emptyList()
                page++
            }
            "add" -> return queue(collectAll(), play = false)
            "back" -> load(library, views.dropLast(1))
            "reload" -> load(library, views)
            is JSONObject ->
                when {
                    intent.has("section") -> {
                        val section = intent.getInt("section")
                        load(library, listOf(View(section, sections[section])))
                    }
                    intent.has("library") ->
                        load(intent.getInt("library"), listOf(View(1, sections[1])))
                    intent.has("search") -> {
                        val term = intent.getString("search").trim()
                        require(term.length in 1..128 && term.none { it.isISOControl() })
                        load(library, listOf(View(-1, "Search results", search = term)))
                    }
                    intent.has("move") -> {
                        val offset =
                            when (intent.getInt("move")) {
                                -1 -> (view.offset - 12).coerceAtLeast(0)
                                1 -> (view.offset + rows.size).also { require(it < total) }
                                else -> error("Invalid direction")
                            }
                        load(library, views.dropLast(1) + view.copy(offset = offset))
                    }
                    intent.has("activate") -> {
                        val index = intent.getInt("activate")
                        val entry = rows[index]
                        if (entry.kind == "Audio") return queue(listOf(entry), play = true)
                        require(entry.kind in listOf("MusicArtist", "MusicAlbum", "Playlist"))
                        load(library, views + View(view.section, entry.name, entry))
                    }
                    else -> error("Invalid gesture")
                }
            else -> error("Invalid operation")
        }
        return null
    }

    /** Restore the current page on tab switches without another login or API request. */
    fun snapshot(): JSONObject {
        val view = views.lastOrNull() ?: return JSONObject()
        return JSONObject()
            .put("page", page)
            .put("heading", view.heading)
            .put("libraries", JSONArray(libraries.map { it.name }))
            .put("library", library)
            .put("section", view.section)
            .put("offset", view.offset)
            .put("total", total)
            .put("back", views.size > 1)
            .put("rows", JSONArray(rows.map { it.display() }))
    }

    /** Release the connection without saving credentials. */
    fun close() {
        api?.close()
        api = null
    }
}
