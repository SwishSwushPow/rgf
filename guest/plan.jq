def nonblank: type == "string" and test("\\S");
def path_array: type == "array" and all(.[]; type == "string");

def generator:
    (.name | nonblank) and (.outputs | path_array and length > 0) and
    (.source_kind == null or (.source_kind | IN("in_repo","external","unknown"))) and
    ([.version,.repository,.directory] | all(.[]; . == null or nonblank)) and
    ((has("inputs") | not) or (.inputs | type == "array" and all(.[];
        (.name | nonblank) and (.version == null or (.version | nonblank))))) and
    (.details | type == "string") and
    (.paths | type == "array" and all(.[];
        (.role | IN("source","input","template","configuration","dependency","instructions")) and
        (.path | nonblank and (test("[[:cntrl:]]") | not) and
            (split("/") | all(.[]; . != "" and . != "." and . != "..")))));

length == 1 and (.[0] |
    type == "object" and
    (keys - ["outcome","summary","generated","uncertain","unreproduced","evidence","generators"] == []) and
    ((.generated + (.unreproduced // [])) as $outputs |
        ((has("generators") | not) or (.generators | type == "array" and all(.[]; generator and
            ((.outputs - $outputs) == []))))) and
    (.summary | nonblank) and (.evidence | type == "string") and
    (.outcome == "failed" or (.evidence | nonblank)) and
    (.generated | path_array) and (.uncertain | path_array) and
    ((has("unreproduced") | not) or (.unreproduced | path_array)) and
    ((.generated + .uncertain + (.unreproduced // [])) as $all |
        ($request[0].changes | map(select(.kind != "deleted") | {key:.path, value:true}) | from_entries) as $known |
        all($all[]; $known[.]) and ($all | length == (unique | length)) and
        (if .outcome == "complete" then
            (.generated | length > 0 and length == ($all | length))
        elif .outcome == "none" then $all == []
        else .outcome == "partial" or .outcome == "failed" end)))
