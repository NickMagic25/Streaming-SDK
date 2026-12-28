"""Pre-open Linux fixture outputs for append without granting directory access."""
from contextlib import contextmanager, ExitStack
import subprocess
import sys


@contextmanager
def provider_outputs(env, **paths):
    env = dict(env)
    with ExitStack() as stack:
        fds = []
        for key, path in paths.items():
            if sys.platform == "linux":
                output = stack.enter_context(path.open("ab"))
                fds.append(output.fileno())
                env[key] = f"fd:{output.fileno()}"
            else:
                env[key] = str(path)
        yield dict(env=env, pass_fds=tuple(fds))


def run_provider(args, *, env, outputs, **kwargs):
    with provider_outputs(env, **outputs) as options:
        return subprocess.run(args, **options, **kwargs)
