#!/usr/bin/env python3
"""Binding manifests agree with the live workspace package metadata.

Version, MIT license, and author identity come from the root Cargo.toml
[workspace.package] block (see docs/versioning.md). Go and PHP stay
versionless: their versions come from a VCS tag, and this test only checks
that documented choice plus their MIT attribution.

Run: PYTHONDONTWRITEBYTECODE=1 python3 tools/test_binding_manifests.py
"""

from __future__ import annotations

import json
import re
import tomllib
import unittest
import xml.etree.ElementTree as ET
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
MAVEN_NS = "http://maven.apache.org/POM/4.0.0"
NUSPEC_NS = "http://schemas.microsoft.com/packaging/2013/05/nuspec.xsd"


def _xml_child(parent: ET.Element, ns: str | None, name: str) -> ET.Element:
    tag = f"{{{ns}}}{name}" if ns else name
    found = parent.find(tag)
    if found is None:
        raise AssertionError(f"missing <{name}> under <{parent.tag}>")
    return found


def _xml_text(parent: ET.Element, ns: str | None, name: str) -> str:
    node = _xml_child(parent, ns, name)
    if node.text is None or not node.text.strip():
        raise AssertionError(f"empty <{name}> under <{parent.tag}>")
    return node.text.strip()


def _gradle_assign(text: str, name: str) -> str:
    match = re.search(
        rf"(?m)^{re.escape(name)}\s*=\s*['\"]([^'\"]+)['\"]\s*$",
        text,
    )
    if match is None:
        raise AssertionError(f"build.gradle has no top-level {name} = ...")
    return match.group(1)


def _cmake_project_body(text: str) -> str:
    """Arguments of project(openxcvr_c ...), respecting double quotes."""
    match = re.search(r"project\s*\(\s*openxcvr_c\b", text)
    if match is None:
        raise AssertionError("missing project(openxcvr_c ...)")
    index = match.end()
    parts: list[str] = []
    while index < len(text):
        char = text[index]
        if char == '"':
            end = text.find('"', index + 1)
            if end < 0:
                raise AssertionError("unterminated string in project(openxcvr_c ...)")
            parts.append(text[index:end + 1])
            index = end + 1
            continue
        if char == ")":
            return "".join(parts)
        parts.append(char)
        index += 1
    raise AssertionError("unterminated project(openxcvr_c ...)")


def _gradle_publication_artifact_id(text: str) -> str:
    """MavenPublication artifactId inside publishing.publications."""
    found = re.findall(
        r"MavenPublication\s*\)\s*\{[^}]*?\bartifactId\s*=\s*['\"]([^'\"]+)['\"]",
        text,
        flags=re.DOTALL,
    )
    if len(found) != 1:
        raise AssertionError(
            f"build.gradle must set exactly one MavenPublication artifactId, found {found}"
        )
    return found[0]


def _gradle_archives_name(text: str) -> str:
    """Jar base name: base.archivesName (Gradle 6+) or legacy archivesBaseName."""
    found = re.findall(
        r"(?m)^(?:archivesBaseName|base\s*\{[^}]*archivesName)\s*=\s*['\"]([^'\"]+)['\"]",
        text,
    )
    nested = re.findall(
        r"archivesName\s*=\s*['\"]([^'\"]+)['\"]",
        text,
    )
    legacy = re.findall(
        r"(?m)^archivesBaseName\s*=\s*['\"]([^'\"]+)['\"]\s*$",
        text,
    )
    names = list(dict.fromkeys([*legacy, *nested, *found]))
    if len(names) != 1:
        raise AssertionError(
            f"build.gradle must set exactly one archives base name, found {names}"
        )
    return names[0]


class BindingManifestTests(unittest.TestCase):
    @classmethod
    def setUpClass(cls) -> None:
        cargo = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))
        package = cargo["workspace"]["package"]
        cls.version = package["version"]
        cls.license = package["license"]
        cls.authors = list(package["authors"])
        cls.repository = package["repository"]
        if cls.license != "MIT":
            raise AssertionError(
                f"workspace license is {cls.license!r}, expected MIT"
            )
        if len(cls.authors) != 1 or not isinstance(cls.authors[0], str) or not cls.authors[0]:
            # Manifest author fields repeat one identity string. More than one
            # workspace author needs an explicit join decision per ecosystem.
            raise AssertionError(
                "workspace.package.authors must be one non-empty string; "
                f"found {cls.authors!r}"
            )
        cls.author = cls.authors[0]

    def test_python_manifest(self) -> None:
        project = tomllib.loads(
            (ROOT / "bindings/python/pyproject.toml").read_text(encoding="utf-8")
        )["project"]
        self.assertEqual(project["version"], self.version)
        self.assertEqual(project["license"], {"text": self.license})
        self.assertEqual(
            [entry["name"] for entry in project["authors"]],
            self.authors,
        )
        self.assertIn("CMIS", project["description"])
        self.assertEqual(project["urls"]["Repository"], self.repository)
        self.assertEqual(project["urls"]["Homepage"], self.repository)

    def test_java_maven_and_gradle_agree_on_jar_name(self) -> None:
        pom = ET.parse(ROOT / "bindings/java/pom.xml").getroot()
        self.assertEqual(_xml_text(pom, MAVEN_NS, "groupId"), "com.openxcvr")
        artifact = _xml_text(pom, MAVEN_NS, "artifactId")
        self.assertEqual(artifact, "transceivers")
        self.assertEqual(_xml_text(pom, MAVEN_NS, "version"), self.version)
        description = _xml_text(pom, MAVEN_NS, "description")
        self.assertIn("CMIS", description)
        self.assertEqual(_xml_text(pom, MAVEN_NS, "url"), self.repository)
        license_name = _xml_text(
            _xml_child(_xml_child(pom, MAVEN_NS, "licenses"), MAVEN_NS, "license"),
            MAVEN_NS,
            "name",
        )
        self.assertEqual(license_name, self.license)
        developer = _xml_text(
            _xml_child(
                _xml_child(pom, MAVEN_NS, "developers"), MAVEN_NS, "developer"
            ),
            MAVEN_NS,
            "name",
        )
        self.assertEqual(developer, self.author)

        gradle = (ROOT / "bindings/java/build.gradle").read_text(encoding="utf-8")
        self.assertEqual(_gradle_assign(gradle, "group"), "com.openxcvr")
        self.assertEqual(_gradle_assign(gradle, "version"), self.version)
        self.assertEqual(_gradle_assign(gradle, "description"), description)
        self.assertEqual(_gradle_archives_name(gradle), artifact)
        self.assertEqual(_gradle_publication_artifact_id(gradle), artifact)
        self.assertRegex(
            gradle,
            r"licenses\s*\{[^}]*name\s*=\s*['\"]"
            + re.escape(self.license)
            + r"['\"]",
        )
        self.assertRegex(
            gradle,
            r"developers\s*\{[^}]*name\s*=\s*['\"]"
            + re.escape(self.author)
            + r"['\"]",
        )
        self.assertIn(f"url = '{self.repository}'", gradle)

        jar = f"{artifact}-{self.version}.jar"
        readme = (ROOT / "bindings/java/README.md").read_text(encoding="utf-8")
        script = (
            ROOT / "bindings/java/consumer-check/run-consumer-check.sh"
        ).read_text(encoding="utf-8")
        for label, text in (("README", readme), ("consumer check", script)):
            self.assertIn(jar, text, label)
            self.assertNotIn(f"java-{self.version}.jar", text, label)
        self.assertIn(self.license, readme)
        self.assertIn(self.author, readme)
        self.assertIn("com.openxcvr:transceivers", readme)
        self.assertIn(f"build/libs/{jar}", script)

    def test_nuget_manifests_and_consumer_agree(self) -> None:
        csproj = ET.parse(
            ROOT / "bindings/csharp/OpenXcvr.Transceivers.csproj"
        ).getroot()
        props = csproj.find("PropertyGroup")
        self.assertIsNotNone(props)
        assert props is not None
        package_id = _xml_text(props, None, "PackageId")
        self.assertEqual(package_id, "OpenXcvr.Transceivers")
        version = _xml_text(props, None, "Version")
        self.assertEqual(version, self.version)
        description = _xml_text(props, None, "Description")
        self.assertEqual(_xml_text(props, None, "Authors"), self.author)
        self.assertEqual(
            _xml_text(props, None, "PackageLicenseExpression"), self.license
        )
        self.assertEqual(_xml_text(props, None, "RepositoryUrl"), self.repository)

        nuspec = ET.parse(ROOT / "bindings/csharp/openxcvr.nuspec").getroot()
        meta = _xml_child(nuspec, NUSPEC_NS, "metadata")
        self.assertEqual(_xml_text(meta, NUSPEC_NS, "id"), package_id)
        self.assertEqual(_xml_text(meta, NUSPEC_NS, "version"), version)
        self.assertEqual(_xml_text(meta, NUSPEC_NS, "authors"), self.author)
        self.assertEqual(_xml_text(meta, NUSPEC_NS, "owners"), self.author)
        self.assertEqual(_xml_text(meta, NUSPEC_NS, "description"), description)
        self.assertEqual(_xml_text(meta, NUSPEC_NS, "license"), self.license)
        self.assertEqual(
            _xml_child(meta, NUSPEC_NS, "license").attrib.get("type"),
            "expression",
        )
        self.assertEqual(_xml_text(meta, NUSPEC_NS, "projectUrl"), self.repository)

        consumer = ET.parse(
            ROOT / "bindings/csharp/tests/consumer-check/Consumer.csproj"
        ).getroot()
        references = [
            node
            for node in consumer.iter("PackageReference")
            if node.attrib.get("Include") == package_id
        ]
        self.assertEqual(len(references), 1)
        self.assertEqual(references[0].attrib.get("Version"), version)

        script = (
            ROOT / "bindings/csharp/tests/consumer-check/run-consumer-check.sh"
        ).read_text(encoding="utf-8")
        self.assertIn(f"{package_id}.{version}.nupkg", script)

    def test_typescript_and_optional_lockfile(self) -> None:
        package = json.loads(
            (ROOT / "bindings/typescript/package.json").read_text(encoding="utf-8")
        )
        self.assertEqual(package["version"], self.version)
        self.assertEqual(package["license"], self.license)
        self.assertEqual(package["author"], self.author)
        self.assertIn("CMIS", package["description"])
        self.assertEqual(package["repository"]["url"], self.repository)

        lock_path = ROOT / "bindings/typescript/package-lock.json"
        if lock_path.is_file():
            lock = json.loads(lock_path.read_text(encoding="utf-8"))
            self.assertEqual(lock["version"], self.version)
            if "packages" in lock:
                self.assertIn("", lock["packages"])
                self.assertEqual(lock["packages"][""]["version"], self.version)

    def test_c_cmake_project_metadata(self) -> None:
        text = (ROOT / "bindings/c/CMakeLists.txt").read_text(encoding="utf-8")
        body = _cmake_project_body(text)
        self.assertRegex(body, rf"\bVERSION\s+{re.escape(self.version)}\b")
        described = re.search(r'DESCRIPTION\s+"([^"]+)"', body)
        self.assertIsNotNone(described)
        assert described is not None
        self.assertIn("CMIS", described.group(1))
        self.assertRegex(
            body,
            rf'HOMEPAGE_URL\s+"{re.escape(self.repository)}"',
        )
        self.assertRegex(
            text,
            rf'(?m)^set\(OPENXCVR_C_LICENSE\s+"{re.escape(self.license)}"\)\s*$',
        )
        self.assertRegex(
            text,
            rf'(?m)^set\(OPENXCVR_C_AUTHOR\s+"{re.escape(self.author)}"\)\s*$',
        )

    def test_go_and_php_stay_versionless_with_mit_attribution(self) -> None:
        go_mod = (ROOT / "bindings/go/go.mod").read_text(encoding="utf-8")
        self.assertRegex(
            go_mod,
            r"(?m)^module github.com/OpenXCVR/openxcvr-lib/bindings/go\s*$",
        )
        self.assertNotRegex(go_mod, r"(?m)^version\s")

        composer = json.loads(
            (ROOT / "bindings/php/composer.json").read_text(encoding="utf-8")
        )
        self.assertNotIn("version", composer)
        self.assertEqual(composer["license"], self.license)

        versioning = (ROOT / "docs/versioning.md").read_text(encoding="utf-8")
        self.assertIn("Deliberately versionless, because the version comes from a VCS tag:", versioning)
        self.assertIn("PHP `composer.json`", versioning)
        self.assertIn(
            "Go module `github.com/OpenXCVR/openxcvr-lib/bindings/go`",
            versioning,
        )

        # Go modules have no license field. The repository LICENSE is the
        # MIT attribution for that module; PHP declares the same license.
        license_text = (ROOT / "LICENSE").read_text(encoding="utf-8")
        self.assertTrue(license_text.startswith("MIT License\n"), license_text[:40])
        self.assertIn(self.author, license_text)
        readme = (ROOT / "README.md").read_text(encoding="utf-8")
        self.assertIn("MIT licensed", readme)


if __name__ == "__main__":
    unittest.main()
