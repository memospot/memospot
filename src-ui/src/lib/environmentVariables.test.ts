import { describe, expect, it } from "vitest";
import { envFromKV, envToKV } from "./environmentVariables";

describe("envToKV function", () => {
    const testCases = [
        {
            name: "parses key=value lines",
            input: "KEY1=value1\nKEY2=value2",
            expected: { KEY1: "value1", KEY2: "value2" }
        },
        {
            name: "preserves whitespace around values",
            input: "KEY1= value with spaces \nKEY2=  another value  ",
            expected: { KEY1: " value with spaces ", KEY2: "  another value  " }
        },
        {
            name: "tolerates CRLF and blank lines",
            input: "KEY1=value1\r\n\nKEY2=value2\r",
            expected: { KEY1: "value1", KEY2: "value2" }
        },
        {
            name: "skips lines without a key or separator",
            input: "=value\n KEY1=value1\nINVALID\nKEY2=value2",
            expected: { KEY1: "value1", KEY2: "value2" }
        }
    ];

    testCases.forEach((testCase) => {
        it(testCase.name, () => {
            // GIVEN the environment text WHEN parsed THEN the map matches
            const result = envToKV(testCase.input);
            expect(result).toEqual(testCase.expected);
        });
    });
});

describe("envFromKV function", () => {
    const testCases = [
        {
            name: "serializes entries as key=value lines",
            input: { KEY1: "value1", KEY2: "value2" },
            expected: "KEY1=value1\nKEY2=value2"
        },
        {
            name: "preserves whitespace around values",
            input: { KEY1: " value with spaces ", KEY2: "  another value  " },
            expected: "KEY1= value with spaces \nKEY2=  another value  "
        }
    ];

    testCases.forEach((testCase) => {
        it(testCase.name, () => {
            // GIVEN the env map WHEN serialized THEN lines match
            const result = envFromKV(testCase.input);
            expect(result).toEqual(testCase.expected);
        });
    });
});
