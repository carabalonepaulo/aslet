class_name AsletMapper
extends RefCounted

## High-level helper around [AsletConn] that maps query rows to GDScript models.
##
## Every method is a coroutine; call it with [code]await[/code]:
## [codeblock]
## var result := await repo.fetch("select * from novels", [], Novel)
## [/codeblock]
##
## Results use the same [code][OK, ...][/code] / [code][FAILED, code, msg][/code]
## convention as Aslet. Failures are also reported with [code]push_error[/code].

var db: AsletConn


func _init(conn: AsletConn) -> void:
	db = conn


## Fetches rows and optionally maps each row to an instance of [param model].
##
## Returns [code][OK, rows_or_models, columns][/code] or
## [code][FAILED, code, msg][/code]. When [param model] is null, the rows are
## returned unchanged.
func fetch(sql: String, params: Array = [], model: GDScript = null) -> Array:
	var result := await db.fetch(sql, params).done as Array
	if result[0] != OK:
		_log_failure(result, sql)
		return result

	if model == null:
		return result

	var rows := result[1] as Array
	var columns := result[2] as PackedStringArray
	return [OK, _map_range(model, rows, columns, 0, rows.size()), columns]


## Fetches the first row and optionally maps it to [param model].
##
## Returns [code][OK, row_or_model_or_null][/code] or
## [code][FAILED, code, msg][/code].
func fetch_one(sql: String, params: Array = [], model: GDScript = null) -> Array:
	var result := await fetch(sql, params)
	if result[0] != OK:
		return result

	var rows := result[1] as Array
	if rows.is_empty():
		return [OK, null]
	if model == null:
		return [OK, rows[0]]

	var columns := result[2] as PackedStringArray
	return [OK, _map_range(model, rows, columns, 0, 1)[0]]


## Fetches the first column of the first row.
##
## Returns [code][OK, value][/code] or [code][FAILED, code, msg][/code].
## [param default] is returned when the query produces no rows.
func fetch_scalar(sql: String, params: Array = [], default: Variant = null) -> Array:
	var result := await fetch(sql, params)
	if result[0] != OK:
		return result

	var rows := result[1] as Array
	if rows.is_empty() or rows[0].is_empty():
		return [OK, default]
	return [OK, rows[0][0]]


## Fetches all rows as dictionaries keyed by column name.
##
## Returns [code][OK, Array[Dictionary]][/code] or
## [code][FAILED, code, msg][/code]. Duplicate column names keep the last value.
func fetch_dicts(sql: String, params: Array = []) -> Array:
	var result := await db.fetch(sql, params).done as Array
	if result[0] != OK:
		_log_failure(result, sql)
		return result

	var rows := result[1] as Array
	var columns := result[2] as PackedStringArray
	var out := []
	out.resize(rows.size())
	for r in rows.size():
		out[r] = _row_to_dict(columns, rows[r])
	return [OK, out]


## Fetches the first row as a dictionary keyed by column name.
##
## Returns [code][OK, Dictionary or null][/code] or
## [code][FAILED, code, msg][/code].
func fetch_dict(sql: String, params: Array = []) -> Array:
	var result := await db.fetch(sql, params).done as Array
	if result[0] != OK:
		_log_failure(result, sql)
		return result

	var rows := result[1] as Array
	if rows.is_empty():
		return [OK, null]
	return [OK, _row_to_dict(result[2] as PackedStringArray, rows[0])]


## Fetches the first column of every row.
##
## Returns [code][OK, Array][/code] or [code][FAILED, code, msg][/code].
func fetch_column(sql: String, params: Array = []) -> Array:
	var result := await db.fetch(sql, params).done as Array
	if result[0] != OK:
		_log_failure(result, sql)
		return result

	var rows := result[1] as Array
	var out := []
	out.resize(rows.size())
	var count := 0
	for row in rows:
		if not row.is_empty():
			out[count] = row[0]
			count += 1
	out.resize(count)
	return [OK, out]


## Executes a statement that does not return rows.
##
## Returns [code][OK, affected][/code] or [code][FAILED, code, msg][/code].
func exec(sql: String, params: Array = []) -> Array:
	var result := await db.exec(sql, params).done as Array
	if result[0] != OK:
		_log_failure(result, sql)
	return result


## Executes a statement once per parameter set, inside one transaction.
##
## Returns [code][OK, affected][/code] or [code][FAILED, code, msg][/code].
func batch_exec(sql: String, params_list: Array) -> Array:
	var result := await db.batch_exec(sql, params_list).done as Array
	if result[0] != OK:
		_log_failure(result, sql)
	return result


## Executes a query once per parameter set, inside one read transaction.
##
## Returns [code][OK, groups, columns][/code] or
## [code][FAILED, code, msg][/code]. [code]groups[i][/code] corresponds to
## [code]params_list[i][/code]; each group is an array of rows, or of models
## when [param model] is set.
func batch_fetch(sql: String, params_list: Array, model: GDScript = null) -> Array:
	var result := await db.batch_fetch(sql, params_list).done as Array
	if result[0] != OK:
		_log_failure(result, sql)
		return result

	var rows := result[1] as Array
	var columns := result[2] as PackedStringArray
	var counts := result[3] as PackedInt64Array
	var groups := []
	groups.resize(counts.size())
	var offset := 0
	for i in counts.size():
		var count := counts[i]
		var group: Array
		if model != null:
			group = _map_range(model, rows, columns, offset, count)
		else:
			group = rows.slice(offset, offset + count)
		groups[i] = group
		offset += count
	return [OK, groups, columns]


func _map_range(model: GDScript, rows: Array, columns: PackedStringArray, offset: int, count: int) -> Array:
	var out := []
	out.resize(count)
	for r in count:
		var instance = model.new()
		var row := rows[offset + r] as Array
		for i in columns.size():
			instance.set(columns[i], row[i])
		out[r] = instance
	return out


func _row_to_dict(columns: PackedStringArray, row: Array) -> Dictionary:
	var out := {}
	for i in columns.size():
		out[columns[i]] = row[i]
	return out


func _log_failure(result: Array, sql: String) -> void:
	push_error("AsletMapper: %s\nSQL: %s" % [result[2], sql])
