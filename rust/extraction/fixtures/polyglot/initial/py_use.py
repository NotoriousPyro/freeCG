from py_a import calculate as compute


def local_helper(x):
    return x + 10


def run(x):
    return compute(local_helper(x))
