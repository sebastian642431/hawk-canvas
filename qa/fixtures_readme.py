import os
import shutil

REPO = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
KEEP = (".rs", ".toml", ".wgsl", ".md", ".json", ".png", ".svg")


def own_source(root):
    """This repository's own crates, as the README picture shows them."""
    for name in ("Cargo.toml", "README.md"):
        os.makedirs(root, exist_ok=True)
        shutil.copy2(os.path.join(REPO, name), os.path.join(root, name))
    crates = os.path.join(REPO, "crates")
    for here, dirs, files in os.walk(crates):
        dirs[:] = [d for d in dirs if d != "target"]
        for file in files:
            if file.endswith(KEEP):
                rel = os.path.relpath(os.path.join(here, file), REPO)
                out = os.path.join(root, rel)
                os.makedirs(os.path.dirname(out), exist_ok=True)
                shutil.copy2(os.path.join(here, file), out)


FIXTURES = {
    "hawk-canvas": own_source,
}
