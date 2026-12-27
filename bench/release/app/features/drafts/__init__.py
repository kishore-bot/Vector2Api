"""The feature drafts. Others may import only `features.drafts.api`."""

from vector2 import Feature

from features.drafts.unit import Drafts

drafts = Feature(Drafts)
