length == 1 and (.[0] | type == "object" and
    (.generated | type == "array") and (.uncertain | type == "array") and
    (.summary | type == "string") and (.evidence | type == "string") and
    (.outcome == "complete" or .outcome == "partial" or .outcome == "none" or .outcome == "failed"))
