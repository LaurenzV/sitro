import java.awt.image.BufferedImage;
import java.io.BufferedReader;
import java.io.File;
import java.io.InputStreamReader;
import java.io.PrintStream;
import java.nio.charset.StandardCharsets;
import java.util.ArrayList;
import java.util.HexFormat;
import java.util.List;
import javax.imageio.ImageIO;
import org.apache.pdfbox.Loader;
import org.apache.pdfbox.pdmodel.PDDocument;
import org.apache.pdfbox.rendering.ImageType;
import org.apache.pdfbox.rendering.PDFRenderer;

public final class PdfboxWorker {
    public static void main(String[] args) throws Exception {
        PrintStream out = new PrintStream(System.out, true, StandardCharsets.UTF_8);
        System.setOut(new PrintStream(System.err, true, StandardCharsets.UTF_8));
        BufferedReader in = new BufferedReader(new InputStreamReader(System.in, StandardCharsets.UTF_8));
        String line;
        while ((line = in.readLine()) != null) {
            String[] fields = line.split("\t", -1);
            String id = fields[0];
            try {
                for (String failure : render(fields)) {
                    out.println("page " + id + " " + failure);
                }
                out.println("done " + id);
            } catch (OutOfMemoryError e) {
                out.println("dying " + id + " out of memory");
                System.exit(3);
                return;
            } catch (Throwable e) {
                out.println("fail " + id + " " + escape(String.valueOf(e)));
            }
        }
    }

    private static List<String> render(String[] fields) throws Exception {
        if (fields.length != 7) {
            throw new IllegalArgumentException("malformed request");
        }
        File input = new File(fields[1]);
        File output = new File(fields[2]);
        float dpi = Float.parseFloat(fields[3]);
        String pageList = fields[4];
        boolean annotations = fields[5].equals("1");
        String password = new String(HexFormat.of().parseHex(fields[6]), StandardCharsets.UTF_8);

        try (PDDocument document = Loader.loadPDF(input, password)) {
            PDFRenderer renderer = new PDFRenderer(document);
            if (!annotations) {
                renderer.setAnnotationsFilter(annotation -> false);
            }
            int count = document.getNumberOfPages();
            List<Long> pages = new ArrayList<>();
            if (pageList.equals("all")) {
                for (long i = 1; i <= count; i++) {
                    pages.add(i);
                }
            } else {
                for (String page : pageList.split(",")) {
                    pages.add(Long.parseLong(page));
                }
            }

            List<String> failed = new ArrayList<>();
            for (long page : pages) {
                if (page < 1 || page > count) {
                    failed.add(page + " the document has " + count + " pages");
                    continue;
                }
                try {
                    BufferedImage image = renderer.renderImageWithDPI((int) page - 1, dpi, ImageType.RGB);
                    ImageIO.write(image, "png", new File(output, "out-" + page + ".png"));
                } catch (OutOfMemoryError e) {
                    throw e;
                } catch (Throwable e) {
                    failed.add(page + " " + escape(String.valueOf(e)));
                }
            }
            return failed;
        }
    }

    private static String escape(String message) {
        return message.replace("\\", "\\\\").replace("\n", "\\n").replace("\r", "").replace("\t", " ");
    }
}
