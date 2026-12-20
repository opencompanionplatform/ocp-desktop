extends RefCounted
## A bounded, self-contained static SVG subset for CPU animation previews.
## Rebuild approved XML rather than passing arbitrary original SVG to ThorVG.
## Unsupported features fail closed with an explicit raster migration hint.
const MAX_INPUT_BYTES := 256 * 1024
const MAX_DIMENSION := 4096
const MAX_PIXELS := 4 * 1024 * 1024
const MAX_ELEMENTS := 256
const MAX_DEPTH := 8
const MAX_NUMBER_TOKENS := 4096
const MAX_COORD := 16384.0
const SHAPES := ["g", "rect", "circle", "ellipse", "line", "polyline", "polygon", "path"]
const PRESENTATION := ["fill", "stroke", "color", "opacity", "fill-opacity", "stroke-opacity", "stroke-width", "stroke-miterlimit", "stroke-linecap", "stroke-linejoin", "fill-rule", "display", "visibility"]
const GEOMETRY := {
	"g": [],
	"rect": ["x", "y", "width", "height", "rx", "ry"],
	"circle": ["cx", "cy", "r"],
	"ellipse": ["cx", "cy", "rx", "ry"],
	"line": ["x1", "y1", "x2", "y2"],
	"polyline": ["points"],
	"polygon": ["points"],
	"path": ["d"],
}

static func _fail(reason: String) -> Dictionary:
	return {"ok": false, "error_code": "svg-preview-requires-raster-export", "error": "SVG preview: %s. Export this sprite as PNG or WebP if it uses unsupported SVG features." % reason}

static func _regex(pattern: String) -> RegEx:
	var result := RegEx.new()
	result.compile(pattern)
	return result

static func _numbers(value: String, number_re: RegEx, remainder_re: RegEx, counter: Array) -> Array[float]:
	var numbers: Array[float] = []
	if remainder_re.search(number_re.sub(value, "", true)) == null:
		return numbers
	var matches := number_re.search_all(value)
	if counter[0] + matches.size() > MAX_NUMBER_TOKENS:
		return numbers
	for token in matches:
		var n := token.get_string().to_float()
		if not is_finite(n) or absf(n) > MAX_COORD:
			return []
		numbers.append(n)
	counter[0] += numbers.size()
	return numbers

static func _length(value: String, number_re: RegEx, counter: Array) -> Array[float]:
	var raw := value.strip_edges().trim_suffix("px")
	var match_value := number_re.search(raw)
	if match_value == null or match_value.get_string() != raw or counter[0] >= MAX_NUMBER_TOKENS:
		return []
	var n := raw.to_float()
	if not is_finite(n) or absf(n) > MAX_COORD:
		return []
	counter[0] += 1
	return [n]

static func _presentation_ok(name: String, value: String, number_re: RegEx, counter: Array) -> bool:
	match name:
		"fill", "stroke", "color":
			return value.length() <= 64 and _regex("^(#[0-9a-fA-F]{3,8}|[a-zA-Z]{1,24}|rgba?\\([0-9.,%\\s]+\\))$").search(value) != null
		"stroke-linecap":
			return value in ["butt", "round", "square"]
		"stroke-linejoin":
			return value in ["miter", "round", "bevel"]
		"fill-rule":
			return value in ["nonzero", "evenodd"]
		"display":
			return value in ["inline", "none"]
		"visibility":
			return value in ["visible", "hidden", "collapse"]
	var n := _length(value, number_re, counter)
	if n.size() != 1:
		return false
	if name in ["opacity", "fill-opacity", "stroke-opacity"]:
		return n[0] >= 0.0 and n[0] <= 1.0
	if name == "stroke-width":
		return n[0] >= 0.0 and n[0] <= 256.0
	if name == "stroke-miterlimit":
		return n[0] >= 1.0 and n[0] <= 16.0
	return false

static func _style_ok(value: String, number_re: RegEx, counter: Array) -> bool:
	if value.length() > 1024:
		return false
	var seen := {}
	for part in value.split(";", false):
		var fields := part.split(":", true, 1)
		if fields.size() != 2:
			return false
		var name := fields[0].strip_edges()
		if name not in PRESENTATION or seen.has(name) or not _presentation_ok(name, fields[1].strip_edges(), number_re, counter):
			return false
		seen[name] = true
	return true

static func _attribute_ok(tag: String, name: String, value: String, number_re: RegEx, list_re: RegEx, counter: Array) -> bool:
	if name in PRESENTATION:
		return _presentation_ok(name, value, number_re, counter)
	if name == "style":
		return _style_ok(value, number_re, counter)
	if name == "id":
		return value.length() <= 64 and _regex("^[a-zA-Z_][a-zA-Z0-9_.-]*$").search(value) != null
	if name == "transform" and tag != "svg":
		# Translations and rotations cannot multiply geometry scale across groups.
		var match_value := _regex("^(translate|rotate)\\s*\\(([^()]*)\\)$").search(value)
		if match_value == null:
			return false
		var args := _numbers(match_value.get_string(2), number_re, list_re, counter)
		if match_value.get_string(1) == "translate":
			return args.size() in [1,2]
		return args.size() in [1,3] and absf(args[0]) <= 360.0
	if tag == "svg":
		if name == "xmlns":
			return value == "http://www.w3.org/2000/svg"
		if name == "version":
			return value in ["1.0","1.1","2.0"]
		if name == "preserveAspectRatio":
			return _regex("^(none|x(Min|Mid|Max)Y(Min|Mid|Max)( (meet|slice))?)$").search(value) != null
		if name == "viewBox":
			var box := _numbers(value, number_re, list_re, counter)
			return box.size() == 4 and box[2] >= 0.5 and box[3] >= 0.5
		if name in ["width","height"]:
			var size := _length(value, number_re, counter)
			return size.size() == 1 and size[0] > 0.0 and size[0] <= MAX_DIMENSION and floorf(size[0]) == size[0]
		return false
	if name not in GEOMETRY.get(tag, []):
		return false
	if name == "d":
		if value.length() > 8192:
			return false
		# Count commands as well as numbers: repeated close-path commands must
		# not bypass the geometry token budget.
		var commands := _regex("[MmZzLlHhVvCcSsQqTtAa]").search_all(number_re.sub(value, "", true))
		if counter[0] + commands.size() > MAX_NUMBER_TOKENS or commands.size() > 512:
			return false
		counter[0] += commands.size()
		var nums := _numbers(value, number_re, _regex("^[MmZzLlHhVvCcSsQqTtAa,\\s]*$"), counter)
		return not nums.is_empty() and _regex("^\\s*[Mm]").search(value) != null
	if name == "points":
		var points := _numbers(value, number_re, list_re, counter)
		return points.size() >= 4 and points.size() % 2 == 0
	var length := _length(value, number_re, counter)
	if length.size() != 1:
		return false
	if name in ["width","height","r","rx","ry"]:
		return length[0] >= 0.0
	return true

static func prepare(data: PackedByteArray) -> Dictionary:
	if data.is_empty() or data.size() > MAX_INPUT_BYTES:
		return _fail("source exceeds the 256 KiB vector input budget")
	var original := data.get_string_from_utf8().strip_edges()
	# No entities, DTD, CDATA, stylesheet or arbitrary processing instructions.
	if original.begins_with("<?xml"):
		var declaration := _regex("^<\\?xml\\s+version=['\"]1\\.[01]['\"](\\s+encoding=['\"](?:UTF-8|utf-8)['\"])?\\s*\\?>").search(original)
		if declaration == null:
			return _fail("unsupported XML declaration")
		original = original.substr(declaration.get_end()).strip_edges()
	if "<!" in original or "<?" in original or "&" in original or "\u0000" in original:
		return _fail("entities, document types and processing instructions are not supported")
	var parser := XMLParser.new()
	if parser.open_buffer(original.to_utf8_buffer()) != OK:
		return _fail("invalid XML")
	var number_re := _regex("[+-]?(?:[0-9]+(?:\\.[0-9]*)?|\\.[0-9]+)(?:[eE][+-]?[0-9]+)?")
	var list_re := _regex("^[,\\s]*$")
	var counter := [0]
	var stack: Array[String] = []
	var output: PackedStringArray = []
	var elements := 0
	var dimensions := Vector2i.ZERO
	var root_closed := false
	var status := parser.read()
	while status == OK:
		match parser.get_node_type():
			XMLParser.NODE_ELEMENT:
				var tag := parser.get_node_name()
				if root_closed or (elements == 0 and tag != "svg") or (elements > 0 and (tag not in SHAPES or stack.is_empty() or stack[-1] not in ["svg","g"])):
					return _fail("unsupported or misplaced element " + tag)
				elements += 1
				if elements > MAX_ELEMENTS or stack.size() >= MAX_DEPTH or parser.get_attribute_count() > 24:
					return _fail("element or nesting budget exceeded")
				var attributes := {}
				for i in parser.get_attribute_count():
					var name := parser.get_attribute_name(i)
					var value := parser.get_attribute_value(i).strip_edges()
					if attributes.has(name) or value.length() > 8192 or not _attribute_ok(tag, name, value, number_re, list_re, counter):
						return _fail("unsupported or out-of-budget attribute " + name)
					attributes[name] = value
				if tag == "svg":
					var box: Array[float] = []
					if attributes.has("viewBox"):
						box = _numbers(attributes["viewBox"], number_re, list_re, counter)
					if not attributes.has("width") or not attributes.has("height"):
						if box.size() != 4 or attributes.has("width") or attributes.has("height"):
							return _fail("explicit pixel dimensions or an integer viewBox are required")
						attributes["width"] = str(box[2])
						attributes["height"] = str(box[3])
					var w := str(attributes["width"]).trim_suffix("px").to_float()
					var h := str(attributes["height"]).trim_suffix("px").to_float()
					if w <= 0.0 or h <= 0.0 or w > MAX_DIMENSION or h > MAX_DIMENSION or floorf(w) != w or floorf(h) != h or w * h > MAX_PIXELS:
						return _fail("raster viewport exceeds the SVG pixel budget")
					if box.size() == 4 and (w / box[2] > 16.0 or h / box[3] > 16.0):
						return _fail("viewBox magnification exceeds the geometry budget")
					dimensions = Vector2i(int(w), int(h))
					attributes["width"] = str(dimensions.x)
					attributes["height"] = str(dimensions.y)
					attributes["xmlns"] = "http://www.w3.org/2000/svg"
				var start := "<" + tag
				for name in attributes:
					start += " %s=\"%s\"" % [name, str(attributes[name]).xml_escape(true)]
				if parser.is_empty():
					output.append(start + "/>")
					if tag == "svg":
						root_closed = true
				else:
					output.append(start + ">")
					stack.append(tag)
			XMLParser.NODE_ELEMENT_END:
				if stack.is_empty() or stack[-1] != parser.get_node_name():
					return _fail("unbalanced XML")
				output.append("</" + stack.pop_back() + ">")
				root_closed = stack.is_empty()
			XMLParser.NODE_TEXT:
				if not parser.get_node_data().strip_edges().is_empty():
					return _fail("text nodes are not supported")
			_:
				return _fail("unsupported XML node")
		status = parser.read()
	if status != ERR_FILE_EOF or not root_closed or not stack.is_empty() or dimensions == Vector2i.ZERO:
		return _fail("incomplete SVG document")
	var canonical := "".join(output).to_utf8_buffer()
	if canonical.size() > MAX_INPUT_BYTES:
		return _fail("canonical vector exceeds input budget")
	return {"ok": true, "dimensions": dimensions, "bytes": canonical}
