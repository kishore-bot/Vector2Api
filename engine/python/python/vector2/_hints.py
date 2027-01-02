"""The annotations of a class or function without loading what they name, on every
Python that the engine runs on. 3.14 and newer evaluate them when they are asked for;
3.13 has evaluated them already."""

import inspect
import sys
from typing import Any

if sys.version_info >= (3, 14):
    import annotationlib

    def annotations_of(target: Any) -> dict[str, Any]:
        """A name that does not exist yet stays a reference."""
        return annotationlib.get_annotations(target, format=annotationlib.Format.FORWARDREF)

    def signature_of(function: Any) -> inspect.Signature:
        """For the names of the parameters: the types are texts."""
        return inspect.signature(function, annotation_format=annotationlib.Format.STRING)

else:
    annotations_of = inspect.get_annotations
    signature_of = inspect.signature
