# Aslet

Aslet is an async SQLite interface for Godot 4.7+. Database work runs on a worker thread, so queries, batches, transactions and backups do not block the main loop.

## Limitations

- Read-only databases in `res://` are opened through a streaming read-only VFS,
  including in exported projects. Writes are not supported there; use `user://`
  for mutable databases.
- It is not possible to create custom SQLite functions from GDScript\
  since all database operations are executed in a separate thread.

## Async Operations

All `Aslet` and `AsletConn` operations are async. Every call returns an
`AsletTask`.\
In GDScript, you can `await` the task's `done` signal to get the result array,
which has the format:

[status, ...results]

- `status` is either `OK` or `FAILED`.
- `results` depends on the operation (e.g., a connection object, fetched rows,
  error code and message).

The addon also ships `AsletMapper`, a small GDScript helper that wraps an
`AsletConn` and exposes awaitable high-level methods (model mapping, scalar,
column and dictionary helpers). It is optional; the low-level API remains
available.

## Example

```gdscript
extends Node


class User extends RefCounted:
    var id: int
    var name: String


var aslet: Aslet
var db: AsletConn


func _init() -> void:
    aslet = Aslet.new()

    # blocking open is fine during initialization; everything else is async
    var result: Array = aslet.open('user://users.db').wait()
    assert(result[0] == OK)
    db = result[1] as AsletConn


func _ready() -> void:
    await _low_level()
    await _high_level()


func _low_level() -> void:
    await db.exec("create table if not exists users (id integer primary key, name text)", []).done
    await db.exec("insert into users (name) values ('Alice')", []).done

    # each inner array represents the parameters for a single row
    var names := [['A'], ['B'], ['C'], ['D'], ['E']]
    var result: Array = await db.batch_exec('insert into users (name) values (?1)', names).done
    assert(result[0] == OK)

    # batch_exec/batch_insert is the throughput path: one worker round trip for
    # the whole batch. One exec per row is only useful for per-row progress.

    # the third value of the return from fetch is a PackedStringArray
    # containing all queried column names
    result = await db.fetch("select * from users", []).done
    assert(result[2] == PackedStringArray(['id', 'name']))
    var rows := result[1] as Array
    for row in rows:
        print(row[0], row[1])

    # one prepared statement and one read transaction for many parameter rows.
    # counts[i] is how many result rows the i-th parameter row produced.
    result = await db.batch_fetch("select * from users where id = ?1", [[1], [2], [3]]).done
    assert(result[0] == OK)
    var batched_rows := result[1] as Array
    var counts := result[3] as PackedInt64Array

    # transactions are independent/isolated
    var tx = (await db.transaction().done)[1] as AsletTransaction
    await tx.exec('insert into users (name) values (?1)', ['hello world']).done
    await tx.commit().done

    # once committed or rolled back, a transaction becomes invalid
    result = await tx.exec('insert into users (name) values (?1)', ['hello world again']).done
    assert(result[0] == FAILED && result[1] == 10001)

    # incremental backup with progress callback
    # copies the database in chunks (10 pages per tick)
    var on_tick := func(page_count: int, remaining: int):
        print('tick %d / %d' % [page_count - remaining, page_count])
    result = await db.backup('user://users2.db', 10, on_tick).done
    assert(result[0] == OK)


func _high_level() -> void:
    var mapper := AsletMapper.new(db)

    # the second argument is params; the model is the third
    var result: Array = await mapper.fetch('select id, name from users', [], User)
    assert(result[0] == OK)
    var users := result[1] as Array
    for user in users:
        print(user.id, user.name)

    # one row as a model
    result = await mapper.fetch_one('select id, name from users where id = ?1', [1], User)
    assert(result[0] == OK && result[1] != null)
    print(result[1].name)

    # rows as dictionaries, without a model
    result = await mapper.fetch_dicts('select id, name from users')
    assert(result[0] == OK)
    print(result[1])

    # scalar and column helpers
    result = await mapper.fetch_scalar('select count(*) from users')
    assert(result[0] == OK)
    print('users: %d' % result[1])

    result = await mapper.fetch_column('select id from users')
    assert(result[0] == OK)
    print('ids: ', result[1])

    # groups[i] corresponds to params_list[i]
    result = await mapper.batch_fetch('select id, name from users where id = ?1', [[1], [2], [3]], User)
    assert(result[0] == OK)
    for group in result[1]:
        for user in group:
            print(user.id, user.name)


func _process(_dt: float) -> void:
    # small timeout means less impact on the main thread and slower task handling
    aslet.poll(5)
```

## Errors

Error codes and ranges are documented in [ERRORS.md](ERRORS.md).

## Philosophy & Governance

### Development Model

Aslet follows a cathedral-style development model. The project does not accept
external code contributions or pull requests.

This decision is intentional and aims to preserve architectural coherence,
predictability, and long-term maintainability.

### Continuity and User Freedom

Aslet is licensed under the MIT License. Users are free to fork, modify, and
maintain their own versions independently.

The codebase is written to be idiomatic and self-explanatory to support this
model without reliance on upstream involvement.
