package dev.pschmitt.tmuxharness.shell

/** What an `<input type=file>` takes: its `accept`, `multiple` and `capture`. [typeOf] knows the type of a name's ending. */
class Wants(accept: List<String>, val many: Boolean, val capture: Boolean, typeOf: (String) -> String?) {
    /** Empty: anything. That is also so if one of them is not known here; the page looks at what it gets itself. */
    val types: List<String>

    init {
        val all = accept.flatMap { it.split(',') }.map { it.trim().lowercase() }.filter(String::isNotEmpty)
        val known = all.map { if (it.contains('/')) it else typeOf(it.removePrefix(".")) }
        types = if (null in known || "*/*" in known) emptyList() else known.filterNotNull().distinct()
    }

    val images = types.isEmpty() || types.any { it.startsWith("image/") }
    val videos = types.isEmpty() || types.any { it.startsWith("video/") }

    fun takes(type: String) = types.isEmpty() || types.any { it == type || it.endsWith("/*") && type.startsWith(it.dropLast(1)) }
}
