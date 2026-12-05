"""Read the pinned Core's serve startup records without admitting Starting as Ready."""


def require_ready(receive):
    starting = receive()
    assert starting is not None and starting.get('event') == 'starting', starting
    instance = starting.get('instance_id')
    assert isinstance(instance, str) and instance, starting
    ready = receive()
    assert ready is not None and ready.get('event') == 'ready', ready
    assert ready.get('instance_id') == instance, (starting, ready)
    return ready
