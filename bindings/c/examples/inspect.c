/* Print one capture's identity and the concepts that module supports.
 *
 * The only argument is a capture path or stem. Open is strict. Identity is the
 * public read_identity_json document, embedded unchanged. Supported names are
 * read from one list_capabilities_json document; json-c parses that document and
 * formats the supported names. This example is not part of the openxcvr_c package.
 *
 *   cargo build -p openxcvr-unified --release
 *   cc -std=c99 -Wall -Wextra -Werror -o inspect bindings/c/examples/inspect.c \
 *     -I bindings/c/include $(pkg-config --cflags --libs json-c) \
 *     -L target/release -Wl,-rpath,target/release -lopenxcvr_unified
 *   ./inspect <capture-path-or-stem>
 */
#include <openxcvr/unified.h>

#include <json-c/json.h>

#include <stdio.h>

static void write_error(const char *prefix, const openxcvr_unified_error *error) {
    fputs(prefix, stderr);
    if (error != NULL && error->message.data != NULL && error->message.len > 0) {
        fwrite(error->message.data, 1, error->message.len, stderr);
    } else {
        fputs("failed", stderr);
    }
    fputc('\n', stderr);
}

int main(int argc, char **argv) {
    openxcvr_unified_xcvr *xcvr = NULL;
    openxcvr_unified_error *error = NULL;
    char *identity = NULL;
    size_t identity_len = 0;
    char *capabilities = NULL;
    size_t capabilities_len = 0;
    struct json_object *root = NULL;
    struct json_object *items = NULL;
    struct json_object *names = NULL;
    size_t i;
    int status = 1;

    if (argc != 2) {
        fputs("usage: inspect <capture-path>\n", stderr);
        return 2;
    }
    if (openxcvr_unified_open_path(argv[1], NULL, &xcvr, &error) != 0 || xcvr == NULL) {
        write_error("", error);
        goto done;
    }
    if (openxcvr_unified_read_identity_json(xcvr, &identity, &identity_len) != 0
        || identity == NULL || identity_len == 0 || identity[0] != '{') {
        fputs("identity failed\n", stderr);
        if (identity != NULL && identity_len > 0) {
            fwrite(identity, 1, identity_len, stderr);
            fputc('\n', stderr);
        }
        goto done;
    }
    if (openxcvr_unified_list_capabilities_json(xcvr, &capabilities, &capabilities_len) != 0
        || capabilities == NULL) {
        fputs("capabilities failed\n", stderr);
        if (capabilities != NULL && capabilities_len > 0) {
            fwrite(capabilities, 1, capabilities_len, stderr);
            fputc('\n', stderr);
        }
        goto done;
    }
    root = json_tokener_parse(capabilities);
    if (root == NULL || !json_object_object_get_ex(root, "capabilities", &items)
        || !json_object_is_type(items, json_type_array)) {
        fputs("capabilities JSON is not a capability list\n", stderr);
        goto done;
    }
    names = json_object_new_array();
    if (names == NULL) {
        fputs("cannot allocate supported list\n", stderr);
        goto done;
    }
    for (i = 0; i < json_object_array_length(items); i++) {
        struct json_object *item = json_object_array_get_idx(items, i);
        struct json_object *supported = NULL;
        struct json_object *concept = NULL;
        if (item == NULL || !json_object_object_get_ex(item, "supported", &supported)
            || !json_object_object_get_ex(item, "concept", &concept)
            || !json_object_is_type(supported, json_type_boolean)
            || !json_object_is_type(concept, json_type_string)) {
            fputs("capabilities JSON has an unexpected entry\n", stderr);
            goto done;
        }
        if (!json_object_get_boolean(supported)) {
            continue;
        }
        json_object_get(concept); /* names takes its own reference on success */
        if (json_object_array_add(names, concept) != 0) {
            json_object_put(concept);
            fputs("cannot append supported concept\n", stderr);
            goto done;
        }
    }

    fputs("{\"identity\":", stdout);
    fwrite(identity, 1, identity_len, stdout);
    printf(",\"supported\":%s}\n", json_object_to_json_string_ext(names, JSON_C_TO_STRING_PLAIN));
    status = 0;

done:
    if (root != NULL) {
        json_object_put(root);
    }
    json_object_put(names);
    openxcvr_unified_string_free(identity);
    openxcvr_unified_string_free(capabilities);
    openxcvr_unified_error_free(error);
    openxcvr_unified_close(xcvr);
    return status;
}
