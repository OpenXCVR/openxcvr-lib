<?php
declare(strict_types=1);
namespace Openxcvr\Unified;

use Openxcvr\Unified\Generated\Standard;

final readonly class PageSet
{
    /** @param list<RawPage> $pages */
    public function __construct(public Standard $standard, public array $pages, public array $left_out,
        public array $absent, public array $unresolved) {}

    public static function fromJson(mixed $input): self
    {
        $v = Decode::object(Decode::node($input), ['standard', 'pages', 'left_out', 'absent', 'unresolved']);
        $standard = Standard::fromValue($v->standard);
        $pages = array_map(RawPage::fromJson(...), Decode::array($v->pages));
        return new self($standard, $pages, self::windows($v->left_out, ['effects', 'use_instead']),
            self::windows($v->absent, []), self::windows($v->unresolved, ['reason']));
    }
    private static function windows(mixed $value, array $fields): array
    {
        return array_map(function ($window) use ($fields) {
            $v = Decode::object($window, ['bank', 'page', ...$fields]);
            $result = ['bank' => Decode::count($v->bank, 255), 'page' => Decode::text($v->page)];
            foreach ($fields as $key) {
                $result[$key] = match ($key) {
                    'effects' => array_map(Decode::text(...), Decode::array($v->effects)),
                    'use_instead' => $v->use_instead === null ? null : Decode::text($v->use_instead),
                    'reason' => Decode::text($v->reason),
                };
            }
            return $result;
        }, Decode::array($value));
    }
    public function toJson(): array
    {
        return ['standard' => $this->standard->toJson(), 'pages' => array_map(fn(RawPage $p) => $p->toJson(), $this->pages),
            'left_out' => $this->left_out, 'absent' => $this->absent, 'unresolved' => $this->unresolved];
    }
    /** Spread into the existing family decoder. It consumes bank zero only. */
    public function decoderArguments(): array
    {
        $pages = [];
        foreach ($this->pages as $page) {
            if ($page->bank === 0) { $pages[$page->page] = $page->bytes; }
        }
        $required = fn(string $label) => $pages[$label] ?? throw new XcvrError('not_supplied', $label, "Decoder requires $label.");
        return match ($this->standard->family) {
            'sff-8472' => [$required('a0h'), $required('a2h')],
            'sff-8636' => [$required('lower'), $required('page-00h')],
            'cmis' => [$required('lower'), $required('page-00h'), $pages['page-01h'] ?? '', $pages['page-11h'] ?? '', self::vdm($pages)],
        };
    }
    private static function vdm(array $pages): array
    {
        $vdm = [];
        foreach (array_diff(range(0x20, 0x2f), [0x2e]) as $id) {
            $label = sprintf('%02xh', $id);
            if (isset($pages['page-' . $label])) { $vdm[$label] = $pages['page-' . $label]; }
        }
        return $vdm;
    }
}
